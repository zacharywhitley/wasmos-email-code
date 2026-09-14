//! SP-initiated SLO correlation store — the `InResponseTo` →
//! [`PendingLogoutRequest`] snapshot map the SP-initiated finish
//! handler consults when the IdP responds to a LogoutRequest WE
//! issued.
//!
//! # Why a separate store from `PendingStore`
//!
//! `PendingStore` (see [`crate::routes::PendingStore`]) holds pending
//! AuthnRequest snapshots keyed by an SP-side cookie. The
//! SP-initiated SLO round-trip is different: the correlation key is
//! the LogoutRequest's `MessageId` (which the IdP echoes back on the
//! response as `InResponseTo`), NOT a cookie value — the local
//! session has already been torn down by the time the response
//! arrives, so we can't rely on a session cookie to look it up.
//!
//! Keeping the two stores separate also keeps the trait shapes
//! narrow: `PendingStore` speaks in `PendingSnapshot<AuthnRequest>`,
//! this store speaks in `PendingSnapshot<LogoutRequest>`.
//!
//! # TTL
//!
//! Entries carry an `expires_at` timestamp. `take_matching` drops
//! entries past their TTL on read (returns `None`); [`InMemoryOutstandingSloIndex`]
//! also does opportunistic GC on write. Default TTL is 5 minutes — a
//! SAML LogoutResponse round-trip should arrive within seconds; five
//! minutes leaves generous headroom for a slow IdP without leaving
//! stale correlation IDs sitting forever.

use std::collections::HashMap;
use std::time::SystemTime;

use saml_rs::{LogoutRequest, PendingSnapshot};
use tokio::sync::RwLock;

/// Pluggable store for outstanding SP-initiated LogoutRequests. The
/// in-memory default is fine for a single-process deployment; multi-
/// node deployments wire a shared backing (Redis / durable KV) so an
/// SP-initiated SLO started on node A can finish on node B.
#[async_trait::async_trait]
pub trait OutstandingSloIndex: Send + Sync {
    /// Record a fresh outstanding LogoutRequest keyed by its message
    /// ID (the `InResponseTo` the IdP will echo on the response).
    /// `expires_at` is the wall-clock time past which the entry is
    /// considered stale.
    async fn insert(
        &self,
        in_response_to: String,
        snapshot: PendingSnapshot<LogoutRequest>,
        expires_at: SystemTime,
    );

    /// Look up + remove the entry matching `in_response_to`. Returns
    /// `None` when nothing matches or the entry has expired.
    async fn take(&self, in_response_to: &str) -> Option<PendingSnapshot<LogoutRequest>>;
}

/// In-memory default. Bounded by the number of concurrent
/// SP-initiated SLO round-trips a single SP process holds; good
/// enough for `vela dev` + single-node production.
#[derive(Debug, Default)]
pub struct InMemoryOutstandingSloIndex {
    inner: RwLock<HashMap<String, (PendingSnapshot<LogoutRequest>, SystemTime)>>,
}

#[async_trait::async_trait]
impl OutstandingSloIndex for InMemoryOutstandingSloIndex {
    async fn insert(
        &self,
        in_response_to: String,
        snapshot: PendingSnapshot<LogoutRequest>,
        expires_at: SystemTime,
    ) {
        let mut guard = self.inner.write().await;
        // Opportunistic GC — cheap while we hold the write lock.
        let now = SystemTime::now();
        guard.retain(|_, (_, exp)| *exp > now);
        guard.insert(in_response_to, (snapshot, expires_at));
    }

    async fn take(&self, in_response_to: &str) -> Option<PendingSnapshot<LogoutRequest>> {
        let mut guard = self.inner.write().await;
        let entry = guard.remove(in_response_to)?;
        if SystemTime::now() >= entry.1 {
            return None;
        }
        Some(entry.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use saml_rs::{LogoutBinding, RelayStateParam};
    use std::time::Duration;

    fn dummy_snapshot(id: &str) -> PendingSnapshot<LogoutRequest> {
        PendingSnapshot::<LogoutRequest>::logout_request(
            id,
            RelayStateParam::absent(),
            "https://idp.example.com/metadata",
            LogoutBinding::Post,
        )
    }

    #[tokio::test]
    async fn insert_then_take_returns_the_snapshot() {
        let idx = InMemoryOutstandingSloIndex::default();
        let expires_at = SystemTime::now() + Duration::from_secs(60);
        idx.insert("_lr-1".into(), dummy_snapshot("_lr-1"), expires_at).await;
        let taken = idx.take("_lr-1").await;
        assert!(taken.is_some(), "must return the entry");
        // Second take is empty — insert-then-take is one-shot.
        assert!(idx.take("_lr-1").await.is_none());
    }

    #[tokio::test]
    async fn take_returns_none_for_unknown_key() {
        let idx = InMemoryOutstandingSloIndex::default();
        assert!(idx.take("nope").await.is_none());
    }

    #[tokio::test]
    async fn take_drops_expired_entries() {
        let idx = InMemoryOutstandingSloIndex::default();
        // Already-expired entry.
        idx.insert(
            "_lr-old".into(),
            dummy_snapshot("_lr-old"),
            SystemTime::now() - Duration::from_secs(1),
        )
        .await;
        assert!(
            idx.take("_lr-old").await.is_none(),
            "expired entry must not be returned"
        );
    }
}
