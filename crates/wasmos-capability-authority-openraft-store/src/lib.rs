//! `wasmos-capability-authority-openraft-store` — ADR-0022
//! scaffold (S1 stub).
//!
//! # What this crate will be
//!
//! An OpenRaft-backed `GrantStore` implementation. Every
//! mutation (`put` / `delete`) routes through `raft.client_write`
//! for quorum commit; reads (`load` / `list` / `list_expired`)
//! bypass the raft path and hit a local replica reader — the
//! same shape `wasmos-chronos-openraft-store` uses for
//! `ChronosStore` (ADR-0015 §S6).
//!
//! # What this crate is TODAY (S1)
//!
//! A scaffold. The `RaftGrantStore` type exists, implements
//! `GrantStore`, and every method returns a `StoreError::Codec`
//! carrying an "S1 stub — not yet implemented" message.
//! Downstream consumers can start writing wiring code against
//! the type; the openraft dep + mutation vocabulary +
//! actor-thread wrapper + storage backends land in S2–S6 per
//! ADR-0022 §Rollout.
//!
//! Landing the scaffold first (rather than jumping straight to
//! S2's mutation vocabulary) has one concrete benefit: the
//! isolated-workspace `[workspace]` block + top-level `exclude`
//! entry land in one commit. Every subsequent slice is
//! additive-inside-this-crate, no top-level `Cargo.toml`
//! churn.
//!
//! See `docs/adr/0022-cross-node-capability-replication.md` for
//! the full design + rollout.

#![deny(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

use uuid::Uuid;

use wasmos_capability_authority::{Grant, GrantFilter, GrantStore, StoreError};

/// Stable error message every `GrantStore` method returns while
/// this crate is on the S1 stub. Kept as a `const` so a
/// downstream test can grep for it precisely rather than
/// pattern-matching a free-text string.
///
/// The `S1 stub` prefix is intentional: when S2 lands and
/// starts returning real errors, any consumer test still asserting
/// on this exact string breaks loudly rather than silently
/// swallowing an unexpected new variant.
pub const S1_STUB_ERROR_MESSAGE: &str =
    "S1 stub: wasmos-capability-authority-openraft-store::RaftGrantStore \
     is not yet implemented — see ADR-0022 §Rollout for the slice plan.";

fn s1_stub_error() -> StoreError {
    StoreError::Codec(S1_STUB_ERROR_MESSAGE.to_string())
}

/// Raft-gated `GrantStore` implementation — ADR-0022's
/// `RaftGrantStore` shape.
///
/// # S1 status
///
/// Constructor is a no-op; every trait method returns
/// [`S1_STUB_ERROR_MESSAGE`] via [`StoreError::Codec`]. The
/// type's identity is stable across the S1→S6 rollout — a
/// caller wiring against `RaftGrantStore::new()` today keeps
/// compiling when S2 replaces the stub with real behavior.
///
/// # Send + Sync
///
/// Required by [`GrantStore: Send + Sync`]. The unit-struct
/// shape satisfies both trivially. When S3 introduces the
/// raft-node handle (a `!Send` `openraft::Raft`), the wrapper
/// will move it onto a dedicated actor thread and expose a
/// `Send + Sync` command channel — same shape
/// `wasmos-chronos-openraft-store` uses for its
/// `OpenRaftChronosStore`.
#[derive(Debug, Default)]
pub struct RaftGrantStore {
    // Deliberately no fields at S1. S2 adds `mutation_vocab`;
    // S3 adds `raft_handle` (via the actor-thread wrapper).
    _s1: (),
}

impl RaftGrantStore {
    /// S1 constructor — takes no config today. S3 will grow a
    /// full `RaftConfig` argument (log-storage backend,
    /// transport, node id, initial membership). The signature
    /// change is deliberate + will land as a semver 0.x bump —
    /// this crate is 0.1.x and downstream consumers pin
    /// accordingly.
    #[must_use]
    pub fn new() -> Self {
        Self { _s1: () }
    }
}

impl GrantStore for RaftGrantStore {
    fn load(&self, grant_id: Uuid) -> Result<Grant, StoreError> {
        let _ = grant_id;
        Err(s1_stub_error())
    }

    fn put(&self, grant: &Grant) -> Result<(), StoreError> {
        let _ = grant;
        Err(s1_stub_error())
    }

    fn delete(&self, grant_id: Uuid, revoked_at_ns: u64) -> Result<(), StoreError> {
        let _ = (grant_id, revoked_at_ns);
        Err(s1_stub_error())
    }

    fn list(&self, filter: GrantFilter<'_>) -> Result<Vec<Grant>, StoreError> {
        let _ = filter;
        Err(s1_stub_error())
    }

    fn list_expired(&self, now_ns: u64) -> Result<Vec<Uuid>, StoreError> {
        let _ = now_ns;
        Err(s1_stub_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_method_returns_the_stable_s1_stub_message() {
        let store = RaftGrantStore::new();

        let id = Uuid::now_v7();
        let err = store.load(id).unwrap_err();
        assert!(matches!(err, StoreError::Codec(msg) if msg == S1_STUB_ERROR_MESSAGE));

        let list_err = store.list(GrantFilter::any()).unwrap_err();
        assert!(matches!(list_err, StoreError::Codec(msg) if msg == S1_STUB_ERROR_MESSAGE));

        let expired_err = store.list_expired(0).unwrap_err();
        assert!(
            matches!(expired_err, StoreError::Codec(msg) if msg == S1_STUB_ERROR_MESSAGE)
        );

        let delete_err = store.delete(id, 1).unwrap_err();
        assert!(matches!(delete_err, StoreError::Codec(msg) if msg == S1_STUB_ERROR_MESSAGE));
    }

    #[test]
    fn implements_send_and_sync_required_by_grant_store_trait() {
        // Compile-time assertion — `GrantStore: Send + Sync`
        // requires the impl to be both. Function bounds fail
        // to compile if `RaftGrantStore` regresses on either.
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<RaftGrantStore>();
    }

    #[test]
    fn stub_message_carries_adr_reference() {
        // Operator ergonomics: greppability for the ADR. If
        // this constant changes shape, downstream doc + ops
        // runbook references break. Assert the load-bearing
        // substring so a future edit that removes "ADR-0022"
        // fails a test rather than silently drifting.
        assert!(
            S1_STUB_ERROR_MESSAGE.contains("ADR-0022"),
            "S1 stub message must reference ADR-0022 for greppability, got: {S1_STUB_ERROR_MESSAGE}"
        );
    }
}
