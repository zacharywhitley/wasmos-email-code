//! Short-lived server-side stash for the OAuth `state` + PKCE
//! verifier + `nonce`.
//!
//! Between the `authorize` redirect and the `callback` we need to
//! remember three things:
//!
//! - The `state` parameter — to prove the callback is a response to
//!   the request this browser started (CSRF defense).
//! - The PKCE code_verifier — the plaintext to send at token exchange,
//!   binding the callback to the request per RFC 7636.
//! - The nonce (optional, but Vela always requests one) — proves the
//!   id_token was minted for this specific request.
//!
//! Keyed by the `state` value. Entries auto-expire (5 min TTL) so a
//! user who starts a login and walks away doesn't leave state in the
//! store forever. Backed by an in-memory `HashMap` for local dev; a
//! production deployment plugs in a Redis-backed store via
//! `StateStore`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;

/// One stored flow. Cleared on callback consumption (single-use) or
/// on TTL expiry.
#[derive(Debug, Clone)]
pub struct StoredFlow {
    pub provider: Arc<str>,
    pub code_verifier: String,
    pub nonce: Option<String>,
    /// Where to redirect the browser after callback. `None` = the
    /// default post-login target (the app root, `"/"`).
    pub return_to: Option<String>,
    pub expires_at: Instant,
}

impl StoredFlow {
    #[must_use]
    pub fn is_expired(&self) -> bool {
        Instant::now() >= self.expires_at
    }
}

/// Pluggable store contract.
#[async_trait]
pub trait StateStore: Send + Sync {
    async fn put(&self, state: String, flow: StoredFlow);
    /// Take-out (single-use). Returns `None` if the key is missing OR
    /// expired.
    async fn take(&self, state: &str) -> Option<StoredFlow>;
}

/// Default in-memory backend. Cheap; not distributed. A production
/// deployment behind a load balancer supplies a Redis-backed impl.
#[derive(Debug, Default)]
pub struct MemoryStateStore {
    inner: tokio::sync::RwLock<HashMap<String, StoredFlow>>,
}

impl MemoryStateStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Default TTL applied to fresh entries. Callers building
    /// [`StoredFlow`] use this to set `expires_at`.
    #[must_use]
    pub fn default_ttl() -> Duration {
        Duration::from_secs(300)
    }
}

#[async_trait]
impl StateStore for MemoryStateStore {
    async fn put(&self, state: String, flow: StoredFlow) {
        // Opportunistic sweep — drop any expired entries while we hold
        // the write lock. Cheap; keeps the map bounded even under
        // walkaway-with-no-callback traffic.
        let mut w = self.inner.write().await;
        w.retain(|_, v| !v.is_expired());
        w.insert(state, flow);
    }

    async fn take(&self, state: &str) -> Option<StoredFlow> {
        let mut w = self.inner.write().await;
        let entry = w.remove(state)?;
        if entry.is_expired() {
            return None;
        }
        Some(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn take_is_single_use() {
        let s = MemoryStateStore::new();
        s.put(
            "abc".into(),
            StoredFlow {
                provider: Arc::from("google"),
                code_verifier: "v".into(),
                nonce: None,
                return_to: None,
                expires_at: Instant::now() + Duration::from_secs(60),
            },
        )
        .await;
        assert!(s.take("abc").await.is_some());
        assert!(s.take("abc").await.is_none());
    }

    #[tokio::test]
    async fn expired_returns_none() {
        let s = MemoryStateStore::new();
        s.put(
            "abc".into(),
            StoredFlow {
                provider: Arc::from("google"),
                code_verifier: "v".into(),
                nonce: None,
                return_to: None,
                expires_at: Instant::now() - Duration::from_secs(1),
            },
        )
        .await;
        assert!(s.take("abc").await.is_none());
    }
}
