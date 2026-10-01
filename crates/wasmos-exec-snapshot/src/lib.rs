//! ADR-0035 Phase-7 optional snapshot capability.
//!
//! A provider that can produce + restore worker-state snapshots
//! (Firecracker today, more in future phases) implements
//! `SnapshotCapable` in addition to the base `ExecutionProvider`
//! trait. Providers that can't (the local-process provider, Fly
//! machines, …) simply don't implement it. The warm-pool and the
//! broker's eventual policy layer check `Any::downcast_ref` or an
//! `is_snapshot_capable()` observer to decide whether to request
//! a restore.
//!
//! The brief (§20) is explicit about three constraints:
//!
//! 1. **Snapshots are provider-local.** The broker merely asks for
//!    a worker; it never names a snapshot.
//! 2. **Vsock state does NOT survive restore.** Readers of a
//!    restored worker's build-agent MUST open a fresh connection.
//! 3. **CPU-model-portability is not guaranteed.** Snapshot pools
//!    must be scoped to compatible host classes.
//!
//! This crate encodes those as types and documentation; a
//! Firecracker provider's `snapshot`/`restore_from_snapshot`
//! implementation enforces #1 by returning a `SnapshotId` the
//! broker treats as opaque, #2 by requiring the first post-restore
//! event to be a fresh handshake, and #3 by scoping the
//! `SnapshotMetadata.host_class` field.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use sha2::{Digest, Sha256};
use thiserror::Error;

use wasmos_exec_broker::{BrokerError, WorkerLease};

/// Opaque identifier for a snapshot. Format: `"snap-<hex>"`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SnapshotId(pub String);

impl SnapshotId {
    pub fn new() -> Self {
        let n = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let mut h = Sha256::new();
        h.update(n.to_le_bytes());
        Self(format!("snap-{}", hex_short(&h.finalize()[..8])))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for SnapshotId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for SnapshotId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// Snapshot metadata — what a provider records about a snapshot
/// so later restores can find a compatible one.
#[derive(Debug, Clone)]
pub struct SnapshotMetadata {
    pub id: SnapshotId,
    pub provider: String,
    pub created_at: SystemTime,
    /// Opaque host-compatibility class. Snapshots created on one
    /// host class must only be restored on a host whose class
    /// matches (brief §20 CPU-model constraint). Providers set
    /// this; the broker never interprets it.
    pub host_class: String,
    /// Toolchain family + version the snapshot was warmed with.
    /// A restore request must either match this or accept
    /// in-worker toolchain reinstall overhead.
    pub environment_family: String,
    pub environment_toolchain: String,
    /// How long after `created_at` the snapshot remains valid.
    pub ttl: Duration,
    /// Content-addressed input digest — mix of (kernel sha, rootfs
    /// sha, warm-script sha). Used to detect stale snapshots when
    /// the underlying image is rebuilt.
    pub input_hash_hex: String,
}

impl SnapshotMetadata {
    pub fn is_expired(&self) -> bool {
        match SystemTime::now().duration_since(self.created_at) {
            Ok(elapsed) => elapsed > self.ttl,
            Err(_) => false, // clock skew — assume still valid
        }
    }
}

#[derive(Debug, Error)]
pub enum SnapshotError {
    #[error(transparent)]
    Broker(#[from] BrokerError),
    #[error("snapshot {id}: not found")]
    NotFound { id: SnapshotId },
    #[error("snapshot {id}: expired")]
    Expired { id: SnapshotId },
    #[error("snapshot {id}: host class mismatch (need {need}, have {have})")]
    HostClassMismatch {
        id: SnapshotId,
        need: String,
        have: String,
    },
    #[error("snapshot: {0}")]
    Other(String),
}

/// Opt-in trait a provider implements to participate in warm-
/// restore flows. A provider that can't snapshot simply doesn't
/// implement it.
///
/// Brief §20 constraints:
/// - `snapshot(lease)` must be callable on a quiesced worker;
///   providers decide what "quiesced" means (Firecracker needs the
///   VM paused via its API, cloud providers need the service
///   stopped).
/// - `restore_from_snapshot` returns a `WorkerLease`; the lease
///   caller MUST open a fresh connection to the build-agent —
///   previous vsock / tunnel state is NOT preserved.
#[async_trait]
pub trait SnapshotCapable: Send + Sync {
    /// Create a snapshot from an existing lease's worker. The
    /// lease is CONSUMED — the provider may destroy the live
    /// worker after snapshotting. Returns metadata the caller
    /// stores for later restore.
    async fn snapshot(
        &self,
        lease: WorkerLease,
    ) -> Result<SnapshotMetadata, SnapshotError>;

    /// Create a fresh worker by restoring from `snapshot`.
    /// Returns a new lease, same shape as `ExecutionProvider::acquire`.
    async fn restore_from_snapshot(
        &self,
        snapshot: &SnapshotId,
    ) -> Result<WorkerLease, SnapshotError>;

    /// Delete a snapshot. Idempotent.
    async fn delete_snapshot(
        &self,
        snapshot: &SnapshotId,
    ) -> Result<(), SnapshotError>;

    /// List known snapshots. Used by a broker policy to find a
    /// compatible one.
    async fn list_snapshots(&self) -> Result<Vec<SnapshotMetadata>, SnapshotError>;
}

/// Helper: compute the input hash for `SnapshotMetadata.input_hash_hex`.
/// Mix every input that influences the warmed state in sorted
/// order so an unrelated change to one component invalidates the
/// snapshot cleanly.
pub fn compute_input_hash(parts: &[(&str, &[u8])]) -> String {
    let mut sorted: Vec<_> = parts.iter().collect();
    sorted.sort_by_key(|(name, _)| *name);
    let mut h = Sha256::new();
    for (name, bytes) in sorted {
        h.update(name.as_bytes());
        h.update(b"\0");
        h.update(bytes);
        h.update(b"\n");
    }
    hex(h.finalize().as_slice())
}

/// Helper: a provider wants its `list_snapshots` filter dropped
/// to only "fresh" entries.
pub fn drop_expired(metas: Vec<SnapshotMetadata>) -> Vec<SnapshotMetadata> {
    metas.into_iter().filter(|m| !m.is_expired()).collect()
}

/// Helper: pool snapshots by host_class so the broker's eventual
/// policy layer can enforce brief §20's CPU-model-portability
/// scoping.
pub fn group_by_host_class(
    metas: &[SnapshotMetadata],
) -> std::collections::HashMap<String, Vec<SnapshotMetadata>> {
    let mut out: std::collections::HashMap<String, Vec<SnapshotMetadata>> =
        std::collections::HashMap::new();
    for m in metas {
        out.entry(m.host_class.clone()).or_default().push(m.clone());
    }
    out
}

/// Helper: a provider's `list_snapshots` wants to deduplicate on
/// input hash so a rebuilt image doesn't leave two "equivalent"
/// snapshots in the pool.
pub fn dedupe_by_input_hash(mut metas: Vec<SnapshotMetadata>) -> Vec<SnapshotMetadata> {
    let mut seen = HashSet::new();
    metas.retain(|m| seen.insert(m.input_hash_hex.clone()));
    metas
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

fn hex_short(bytes: &[u8]) -> String {
    hex(bytes)
}

/// An in-memory snapshot registry a provider can use to track
/// metadata without inventing its own storage. The provider still
/// owns the actual snapshot image files; this just maps `SnapshotId`
/// → `SnapshotMetadata`.
pub struct InMemorySnapshotRegistry {
    inner: Arc<tokio::sync::RwLock<std::collections::HashMap<SnapshotId, SnapshotMetadata>>>,
}

impl InMemorySnapshotRegistry {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(tokio::sync::RwLock::new(
                std::collections::HashMap::new(),
            )),
        }
    }
    pub async fn insert(&self, meta: SnapshotMetadata) {
        self.inner.write().await.insert(meta.id.clone(), meta);
    }
    pub async fn remove(&self, id: &SnapshotId) -> Option<SnapshotMetadata> {
        self.inner.write().await.remove(id)
    }
    pub async fn get(&self, id: &SnapshotId) -> Option<SnapshotMetadata> {
        self.inner.read().await.get(id).cloned()
    }
    pub async fn all(&self) -> Vec<SnapshotMetadata> {
        self.inner.read().await.values().cloned().collect()
    }
}

impl Default for InMemorySnapshotRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(host: &str, env: &str, age_secs: u64) -> SnapshotMetadata {
        SnapshotMetadata {
            id: SnapshotId::new(),
            provider: "firecracker".into(),
            created_at: SystemTime::now() - Duration::from_secs(age_secs),
            host_class: host.into(),
            environment_family: "rust".into(),
            environment_toolchain: env.into(),
            ttl: Duration::from_secs(60 * 60),
            input_hash_hex: "deadbeef".into(),
        }
    }

    #[test]
    fn snapshot_ids_are_distinct() {
        let a = SnapshotId::new();
        let b = SnapshotId::new();
        assert_ne!(a, b);
    }

    #[test]
    fn is_expired_true_when_past_ttl() {
        let mut m = meta("x86-skylake", "stable", 0);
        m.ttl = Duration::from_secs(1);
        m.created_at = SystemTime::now() - Duration::from_secs(10);
        assert!(m.is_expired());
    }

    #[test]
    fn is_expired_false_when_fresh() {
        let m = meta("x86-skylake", "stable", 0);
        assert!(!m.is_expired());
    }

    #[test]
    fn input_hash_is_order_insensitive() {
        let h1 = compute_input_hash(&[
            ("kernel", b"a"),
            ("rootfs", b"b"),
        ]);
        let h2 = compute_input_hash(&[
            ("rootfs", b"b"),
            ("kernel", b"a"),
        ]);
        assert_eq!(h1, h2);
    }

    #[test]
    fn input_hash_distinguishes_content() {
        let h1 = compute_input_hash(&[("kernel", b"a")]);
        let h2 = compute_input_hash(&[("kernel", b"b")]);
        assert_ne!(h1, h2);
    }

    #[test]
    fn group_by_host_class_separates() {
        let a = meta("intel-skylake", "stable", 0);
        let b = meta("intel-skylake", "stable", 0);
        let c = meta("amd-epyc", "stable", 0);
        let groups = group_by_host_class(&[a, b, c]);
        assert_eq!(groups["intel-skylake"].len(), 2);
        assert_eq!(groups["amd-epyc"].len(), 1);
    }

    #[test]
    fn dedupe_keeps_one_per_input_hash() {
        let mut a = meta("x86", "stable", 0);
        let mut b = meta("x86", "stable", 0);
        let c = meta("x86", "stable", 0);
        a.input_hash_hex = "aaa".into();
        b.input_hash_hex = "aaa".into(); // dup
        let x = c; // keep c as "bbb"
        let mut c = x;
        c.input_hash_hex = "bbb".into();
        let out = dedupe_by_input_hash(vec![a, b, c]);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn drop_expired_filters() {
        let mut fresh = meta("x86", "stable", 0);
        fresh.ttl = Duration::from_secs(60);
        let mut stale = meta("x86", "stable", 1000);
        stale.ttl = Duration::from_secs(10);
        let out = drop_expired(vec![fresh.clone(), stale]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, fresh.id);
    }

    #[tokio::test]
    async fn registry_insert_get_remove() {
        let reg = InMemorySnapshotRegistry::new();
        let m = meta("x86", "stable", 0);
        let id = m.id.clone();
        reg.insert(m).await;
        assert!(reg.get(&id).await.is_some());
        assert!(reg.remove(&id).await.is_some());
        assert!(reg.get(&id).await.is_none());
    }
}
