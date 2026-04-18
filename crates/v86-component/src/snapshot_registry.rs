//! R2.3 — Snapshot registry.
//!
//! Maps human-readable names to snapshot digests. The registry
//! is a pointer system over content-addressed artifacts — it
//! stores references, not data.
//!
//! ## Model
//!
//! - **Alias**: mutable pointer from a name to a snapshot digest
//! - **Snapshot**: immutable, content-addressed artifact
//! - **Artifact**: immutable, content-addressed chunk/extent
//!
//! Resolution: `name → digest → URL/path → restore`
//!
//! ## Storage
//!
//! Local registry stored as a JSON file:
//!   `<registry_root>/registry.json`
//!
//! Suitable for single-user local usage. Remote registry support
//! uses HTTP GET/PUT on `/alias/<name>`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// ----------------------------------------------------------------
// AliasEntry
// ----------------------------------------------------------------

/// A single alias in the registry.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AliasEntry {
    /// Content-addressed snapshot digest (e.g., `blake3:abc123`).
    pub digest: String,
    /// Source locator where the snapshot artifacts can be fetched.
    pub source: String,
    /// When this alias was last updated.
    pub updated_at: String,
    /// Optional metadata.
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

// ----------------------------------------------------------------
// RegistryStore
// ----------------------------------------------------------------

/// Local JSON-backed registry store.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct RegistryStore {
    #[serde(default)]
    aliases: BTreeMap<String, AliasEntry>,
}

impl RegistryStore {
    fn new() -> Self {
        Self {
            aliases: BTreeMap::new(),
        }
    }
}

// ----------------------------------------------------------------
// SnapshotRegistry
// ----------------------------------------------------------------

/// Local snapshot registry — maps names to snapshot digests.
pub struct SnapshotRegistry {
    root: PathBuf,
    store: RegistryStore,
}

impl SnapshotRegistry {
    /// Open or create a registry at the given root directory.
    pub fn open(root: &Path) -> Self {
        let store_path = root.join("registry.json");
        let store = std::fs::read_to_string(&store_path)
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_else(RegistryStore::new);

        Self {
            root: root.to_path_buf(),
            store,
        }
    }

    /// Default registry root.
    pub fn default_root() -> PathBuf {
        if let Ok(dir) = std::env::var("V86_REGISTRY_DIR") {
            return PathBuf::from(dir);
        }
        PathBuf::from("/tmp/wasmmachine-registry")
    }

    /// Resolve a name to an alias entry.
    pub fn resolve(&self, name: &str) -> Option<&AliasEntry> {
        self.store.aliases.get(name)
    }

    /// Publish: create or update an alias.
    pub fn publish(
        &mut self,
        name: &str,
        digest: &str,
        source: &str,
    ) -> Result<(), String> {
        let entry = AliasEntry {
            digest: digest.to_string(),
            source: source.to_string(),
            updated_at: format!("seq-{}", self.store.aliases.len() + 1),
            metadata: BTreeMap::new(),
        };
        self.store.aliases.insert(name.to_string(), entry);
        self.save()
    }

    /// Publish with metadata.
    pub fn publish_with_metadata(
        &mut self,
        name: &str,
        digest: &str,
        source: &str,
        metadata: BTreeMap<String, String>,
    ) -> Result<(), String> {
        let entry = AliasEntry {
            digest: digest.to_string(),
            source: source.to_string(),
            updated_at: format!("seq-{}", self.store.aliases.len() + 1),
            metadata,
        };
        self.store.aliases.insert(name.to_string(), entry);
        self.save()
    }

    /// List all aliases.
    pub fn list(&self) -> Vec<(&str, &AliasEntry)> {
        self.store.aliases.iter()
            .map(|(k, v)| (k.as_str(), v))
            .collect()
    }

    /// Remove an alias.
    pub fn remove(&mut self, name: &str) -> Result<bool, String> {
        let existed = self.store.aliases.remove(name).is_some();
        if existed {
            self.save()?;
        }
        Ok(existed)
    }

    /// Persist the registry to disk.
    fn save(&self) -> Result<(), String> {
        let _ = std::fs::create_dir_all(&self.root);
        let json = serde_json::to_string_pretty(&self.store)
            .map_err(|e| format!("serialize registry: {}", e))?;
        let store_path = self.root.join("registry.json");
        std::fs::write(&store_path, json)
            .map_err(|e| format!("write registry: {}", e))
    }
}

// ----------------------------------------------------------------
// Name resolution
// ----------------------------------------------------------------

/// Resolved snapshot reference — the result of name resolution.
#[derive(Debug, Clone)]
pub enum ResolvedRef {
    /// A URL or file path (direct locator).
    Locator(crate::snapshot_transport::SnapshotLocator),
    /// A local path with machine-id/snapshot-id (legacy format).
    LocalPath {
        snapshot_root: String,
        machine_id: String,
        snapshot_id: String,
    },
}

/// Resolve a V86_RESTORE_SNAPSHOT value to a concrete reference.
///
/// Resolution order:
/// 1. If it's a URL (http:// or https://) → Locator
/// 2. If it contains '/' and looks like machine-id/snapshot-id → LocalPath
/// 3. Local registry name lookup
/// 4. Remote registry fallback (R2.4) → cache locally on hit
pub fn resolve_snapshot_ref(
    value: &str,
    snapshot_root: &str,
    registry: &mut SnapshotRegistry,
    remote: Option<&crate::registry_client::RemoteRegistry>,
) -> Result<ResolvedRef, String> {
    // 1. URL
    if value.starts_with("http://") || value.starts_with("https://") {
        return Ok(ResolvedRef::Locator(
            crate::snapshot_transport::SnapshotLocator::parse(value),
        ));
    }

    // 2. machine-id/snapshot-id (contains '/' and doesn't look like a name)
    if value.contains('/') && !value.contains(' ') {
        let parts: Vec<&str> = value.splitn(2, '/').collect();
        if parts.len() == 2 {
            return Ok(ResolvedRef::LocalPath {
                snapshot_root: snapshot_root.to_string(),
                machine_id: parts[0].to_string(),
                snapshot_id: parts[1].to_string(),
            });
        }
    }

    // 3. Local registry name lookup
    if let Some(entry) = registry.resolve(value) {
        eprintln!("v86 registry: local hit for '{}'", value);
        return Ok(ResolvedRef::Locator(
            crate::snapshot_transport::SnapshotLocator::parse(&entry.source),
        ));
    }

    // 4. Remote registry fallback (R2.4)
    if let Some(remote_reg) = remote {
        eprintln!("v86 registry: local miss for '{}', trying remote", value);
        match remote_reg.resolve(value) {
            Ok(Some(resp)) => {
                eprintln!(
                    "v86 registry: remote hit for '{}' → {}",
                    value, &resp.digest[..30.min(resp.digest.len())],
                );
                // Cache locally for offline reuse.
                let _ = registry.publish(value, &resp.digest, &resp.source);
                eprintln!("v86 registry: cached '{}' locally", value);
                return Ok(ResolvedRef::Locator(
                    crate::snapshot_transport::SnapshotLocator::parse(&resp.source),
                ));
            }
            Ok(None) => {
                eprintln!("v86 registry: remote miss for '{}'", value);
            }
            Err(e) => {
                eprintln!("v86 registry: remote error for '{}': {}", value, e);
            }
        }
    }

    Err(format!(
        "cannot resolve '{}': not a URL, not a machine-id/snapshot-id, \
         and not found in local or remote registry",
        value,
    ))
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn test_registry(name: &str) -> (PathBuf, SnapshotRegistry) {
        let dir = std::env::temp_dir().join(format!("v86-reg-{}", name));
        let _ = std::fs::remove_dir_all(&dir);
        let reg = SnapshotRegistry::open(&dir);
        (dir, reg)
    }

    #[test]
    fn empty_registry() {
        let (_dir, reg) = test_registry("empty");
        assert!(reg.list().is_empty());
        assert!(reg.resolve("nonexistent").is_none());
        let _ = std::fs::remove_dir_all(&_dir);
    }

    #[test]
    fn publish_and_resolve() {
        let (dir, mut reg) = test_registry("pub-resolve");
        reg.publish("dev-shell", "blake3:abc123", "file:///tmp/snap").unwrap();

        let entry = reg.resolve("dev-shell").unwrap();
        assert_eq!(entry.digest, "blake3:abc123");
        assert_eq!(entry.source, "file:///tmp/snap");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn publish_overwrites() {
        let (dir, mut reg) = test_registry("overwrite");
        reg.publish("shell", "blake3:aaa", "file:///a").unwrap();
        reg.publish("shell", "blake3:bbb", "file:///b").unwrap();

        let entry = reg.resolve("shell").unwrap();
        assert_eq!(entry.digest, "blake3:bbb");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_aliases() {
        let (dir, mut reg) = test_registry("list");
        reg.publish("alpha", "blake3:111", "file:///a").unwrap();
        reg.publish("beta", "blake3:222", "file:///b").unwrap();

        let list = reg.list();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].0, "alpha");
        assert_eq!(list[1].0, "beta");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_alias() {
        let (dir, mut reg) = test_registry("remove");
        reg.publish("temp", "blake3:xxx", "file:///x").unwrap();
        assert!(reg.resolve("temp").is_some());

        reg.remove("temp").unwrap();
        assert!(reg.resolve("temp").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persistence_across_opens() {
        let (dir, mut reg) = test_registry("persist");
        reg.publish("persist-test", "blake3:ppp", "file:///p").unwrap();
        drop(reg);

        let reg2 = SnapshotRegistry::open(&dir);
        let entry = reg2.resolve("persist-test").unwrap();
        assert_eq!(entry.digest, "blake3:ppp");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_url() {
        let (_dir, mut reg) = test_registry("resolve-url");
        let resolved = resolve_snapshot_ref(
            "https://example.com/snap",
            "/snapshots",
            &mut reg,
            None,
        ).unwrap();
        assert!(matches!(resolved, ResolvedRef::Locator(_)));
        let _ = std::fs::remove_dir_all(&_dir);
    }

    #[test]
    fn resolve_local_path() {
        let (_dir, mut reg) = test_registry("resolve-local");
        let resolved = resolve_snapshot_ref(
            "v86-machine/snap-001",
            "/snapshots",
            &mut reg,
            None,
        ).unwrap();
        assert!(matches!(resolved, ResolvedRef::LocalPath { .. }));
        let _ = std::fs::remove_dir_all(&_dir);
    }

    #[test]
    fn resolve_name_from_registry() {
        let (dir, mut reg) = test_registry("resolve-name");
        reg.publish("my-shell", "blake3:abc", "file:///tmp/snap").unwrap();

        let resolved = resolve_snapshot_ref(
            "my-shell",
            "/snapshots",
            &mut reg,
            None,
        ).unwrap();
        assert!(matches!(resolved, ResolvedRef::Locator(_)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_unknown_name_fails() {
        let (_dir, mut reg) = test_registry("resolve-fail");
        let result = resolve_snapshot_ref("nonexistent", "/snapshots", &mut reg, None);
        assert!(result.is_err());
        let _ = std::fs::remove_dir_all(&_dir);
    }
}
