//! Tiny TTL cache used for discovery + JWKS caching. Kept local so the
//! crate doesn't pull a full cache dep.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::RwLock;

/// A per-key TTL cache with a synchronous read path. Values are wrapped
/// in [`Arc`] so readers don't block writers on drop.
#[derive(Debug)]
pub struct TtlCache<K, V> {
    inner: RwLock<HashMap<K, Entry<V>>>,
}

#[derive(Debug)]
struct Entry<V> {
    val: Arc<V>,
    expires_at: Instant,
}

impl<K, V> Default for TtlCache<K, V> {
    fn default() -> Self {
        Self { inner: RwLock::new(HashMap::new()) }
    }
}

impl<K, V> TtlCache<K, V>
where
    K: std::hash::Hash + Eq + Clone,
{
    pub async fn get(&self, key: &K) -> Option<Arc<V>> {
        let guard = self.inner.read().await;
        let e = guard.get(key)?;
        if Instant::now() >= e.expires_at {
            return None;
        }
        Some(e.val.clone())
    }

    pub async fn insert(&self, key: K, val: V, ttl: Duration) -> Arc<V> {
        let arc = Arc::new(val);
        let expires_at = Instant::now() + ttl;
        self.inner
            .write()
            .await
            .insert(key, Entry { val: arc.clone(), expires_at });
        arc
    }

    pub async fn invalidate(&self, key: &K) {
        self.inner.write().await.remove(key);
    }
}
