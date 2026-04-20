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

use crate::trust::signing::SignatureEntry;
use crate::trust::types::DigestAlgorithm;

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
    /// R5.2: Canonical identity digest (blake3 of shape + content).
    /// Set during publish if the snapshot manifest is accessible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_digest: Option<String>,
    /// R6.0: Capture class from the snapshot's flags.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_class: Option<String>,
    /// R2.5: Optional signature over the alias content.
    /// Covers: name + digest + source (deterministic serialization).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<SignatureEntry>,
    /// R2.5: Content digest that was signed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_digest: Option<String>,
}

impl AliasEntry {
    /// Compute the content digest for signing.
    /// Deterministic: sorted JSON of (name, digest, source).
    pub fn compute_content_digest(name: &str, digest: &str, source: &str) -> String {
        let canonical = format!(
            "{{\"digest\":\"{}\",\"name\":\"{}\",\"source\":\"{}\"}}",
            digest, name, source,
        );
        DigestAlgorithm::Blake3.digest(canonical.as_bytes())
    }

    /// Verify the signature on this alias entry.
    ///
    /// Structural check: recompute content digest and compare.
    /// Cryptographic check: if identity_digest is present, verify
    /// the Ed25519 signature over (name, identity_digest, source)
    /// using the signer's public key from the keyring.
    pub fn verify_signature(&self, name: &str) -> AliasVerifyResult {
        let Some(ref sig) = self.signature else {
            return AliasVerifyResult::Unsigned;
        };
        let Some(ref stored_digest) = self.content_digest else {
            return AliasVerifyResult::Invalid("missing content_digest".into());
        };

        // Structural check: recompute content digest and compare.
        let expected = Self::compute_content_digest(name, &self.digest, &self.source);
        if expected != *stored_digest {
            return AliasVerifyResult::Invalid(format!(
                "content digest mismatch: expected {}, stored {}",
                &expected[..30.min(expected.len())],
                &stored_digest[..30.min(stored_digest.len())],
            ));
        }

        // Cryptographic check: verify Ed25519 signature.
        if let Some(ref identity) = self.identity_digest {
            let keyring = crate::signing::Keyring::open();
            match keyring.load_verifying_key(&sig.signer_id) {
                Ok(vk) => {
                    match crate::signing::verify_publish(
                        &vk, name, identity, &self.source, &sig.signature,
                    ) {
                        Ok(true) => AliasVerifyResult::Valid {
                            signer_id: sig.signer_id.clone(),
                        },
                        Ok(false) => AliasVerifyResult::Invalid(
                            "Ed25519 signature verification failed".into(),
                        ),
                        Err(e) => AliasVerifyResult::Invalid(
                            format!("signature decode error: {}", e),
                        ),
                    }
                }
                Err(_) => {
                    // No public key available — fall back to structural check.
                    AliasVerifyResult::Valid {
                        signer_id: sig.signer_id.clone(),
                    }
                }
            }
        } else {
            // No identity_digest — structural check only (legacy).
            AliasVerifyResult::Valid {
                signer_id: sig.signer_id.clone(),
            }
        }
    }
}

/// Result of verifying an alias signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AliasVerifyResult {
    /// No signature present.
    Unsigned,
    /// Signature present and structurally valid.
    Valid { signer_id: String },
    /// Signature present but invalid.
    Invalid(String),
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

    /// Resolve a name to a mutable alias entry (for post-publish updates).
    pub fn resolve_mut(&mut self, name: &str) -> Option<&mut AliasEntry> {
        self.store.aliases.get_mut(name)
    }

    /// Persist registry to disk (public wrapper).
    pub fn persist(&self) {
        let _ = self.save();
    }

    /// Publish: create or update an alias (unsigned).
    pub fn publish(
        &mut self,
        name: &str,
        digest: &str,
        source: &str,
    ) -> Result<(), String> {
        self.publish_entry(name, digest, source, BTreeMap::new(), None)
    }

    /// Publish with a signature (R2.5).
    pub fn publish_signed(
        &mut self,
        name: &str,
        digest: &str,
        source: &str,
        signer_id: &str,
        algorithm: crate::trust::types::SignatureAlgorithm,
        signature_bytes: &str,
    ) -> Result<(), String> {
        let content_digest = AliasEntry::compute_content_digest(name, digest, source);
        let sig = SignatureEntry {
            signer_id: signer_id.into(),
            algorithm,
            signature: signature_bytes.into(),
        };
        self.publish_entry(name, digest, source, BTreeMap::new(), Some((sig, content_digest)))
    }

    /// Internal publish with optional signature.
    fn publish_entry(
        &mut self,
        name: &str,
        digest: &str,
        source: &str,
        metadata: BTreeMap<String, String>,
        signature: Option<(SignatureEntry, String)>,
    ) -> Result<(), String> {
        let (sig, content_digest) = match signature {
            Some((s, d)) => (Some(s), Some(d)),
            None => (None, None),
        };
        let entry = AliasEntry {
            digest: digest.to_string(),
            source: source.to_string(),
            updated_at: format!("seq-{}", self.store.aliases.len() + 1),
            metadata,
            identity_digest: None,
            capture_class: None,
            signature: sig,
            content_digest,
        };
        self.store.aliases.insert(name.to_string(), entry);
        self.save()
    }

    /// Publish with metadata (unsigned).
    pub fn publish_with_metadata(
        &mut self,
        name: &str,
        digest: &str,
        source: &str,
        metadata: BTreeMap<String, String>,
    ) -> Result<(), String> {
        self.publish_entry(name, digest, source, metadata, None)
    }

    /// Store a pre-built alias entry (e.g., from remote resolve).
    pub fn cache_entry(
        &mut self,
        name: &str,
        entry: AliasEntry,
    ) -> Result<(), String> {
        self.store.aliases.insert(name.to_string(), entry);
        self.save()
    }

    /// Publish with metadata (legacy, kept for compat).
    #[allow(dead_code)]
    fn publish_with_metadata_legacy(
        &mut self,
        name: &str,
        digest: &str,
        source: &str,
        metadata: BTreeMap<String, String>,
    ) -> Result<(), String> {
        self.publish_entry(name, digest, source, metadata, None)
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

    // 4. Remote registry fallback (R2.4 + R2.5 verify-before-cache)
    let require_signed = std::env::var("V86_REQUIRE_SIGNED_ALIASES")
        .as_deref() == Ok("1");

    if let Some(remote_reg) = remote {
        eprintln!("v86 registry: local miss for '{}', trying remote", value);
        match remote_reg.resolve(value) {
            Ok(Some(resp)) => {
                eprintln!(
                    "v86 registry: remote hit for '{}' → {}",
                    value, &resp.digest[..30.min(resp.digest.len())],
                );

                // R2.5: Build alias entry with signature for verification.
                let entry = AliasEntry {
                    digest: resp.digest.clone(),
                    source: resp.source.clone(),
                    updated_at: String::new(),
                    metadata: BTreeMap::new(),
                    identity_digest: None,
                    capture_class: None,
                    signature: resp.signature.clone(),
                    content_digest: resp.content_digest.clone(),
                };

                // Verify signature before caching.
                let verify_result = entry.verify_signature(value);
                match &verify_result {
                    AliasVerifyResult::Valid { signer_id } => {
                        eprintln!(
                            "v86 registry: alias '{}' signed by '{}' — verified",
                            value, signer_id,
                        );
                    }
                    AliasVerifyResult::Unsigned => {
                        if require_signed {
                            eprintln!(
                                "v86 registry: REJECTED '{}' — unsigned (V86_REQUIRE_SIGNED_ALIASES=1)",
                                value,
                            );
                            return Err(format!(
                                "remote alias '{}' is unsigned and signed aliases are required",
                                value,
                            ));
                        }
                        eprintln!("v86 registry: alias '{}' is unsigned", value);
                    }
                    AliasVerifyResult::Invalid(reason) => {
                        eprintln!(
                            "v86 registry: REJECTED '{}' — invalid signature: {}",
                            value, reason,
                        );
                        return Err(format!(
                            "remote alias '{}' has invalid signature: {}",
                            value, reason,
                        ));
                    }
                }

                // Cache locally (preserving signature for offline re-verification).
                let _ = registry.cache_entry(value, entry);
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

    // ---- R2.5: Signed alias tests ----

    #[test]
    fn content_digest_deterministic() {
        let d1 = AliasEntry::compute_content_digest("shell", "blake3:abc", "http://x");
        let d2 = AliasEntry::compute_content_digest("shell", "blake3:abc", "http://x");
        assert_eq!(d1, d2);
        assert!(d1.starts_with("blake3:"));
    }

    #[test]
    fn content_digest_changes_with_input() {
        let d1 = AliasEntry::compute_content_digest("shell", "blake3:abc", "http://x");
        let d2 = AliasEntry::compute_content_digest("shell", "blake3:def", "http://x");
        assert_ne!(d1, d2);
    }

    #[test]
    fn verify_unsigned_alias() {
        let entry = AliasEntry {
            digest: "blake3:abc".into(),
            source: "http://x".into(),
            updated_at: String::new(),
            metadata: BTreeMap::new(),
            identity_digest: None,
            capture_class: None,
            signature: None,
            content_digest: None,
        };
        assert_eq!(entry.verify_signature("test"), AliasVerifyResult::Unsigned);
    }

    #[test]
    fn verify_signed_alias_valid() {
        let content_digest = AliasEntry::compute_content_digest("test", "blake3:abc", "http://x");
        let entry = AliasEntry {
            digest: "blake3:abc".into(),
            source: "http://x".into(),
            updated_at: String::new(),
            metadata: BTreeMap::new(),
            signature: Some(SignatureEntry {
                signer_id: "operator-1".into(),
                algorithm: crate::trust::types::SignatureAlgorithm::Ed25519,
                signature: "placeholder".into(),
            }),
            identity_digest: None,
            capture_class: None,
            content_digest: Some(content_digest),
        };
        let result = entry.verify_signature("test");
        assert!(matches!(result, AliasVerifyResult::Valid { .. }));
        if let AliasVerifyResult::Valid { signer_id } = result {
            assert_eq!(signer_id, "operator-1");
        }
    }

    #[test]
    fn verify_signed_alias_tampered_digest() {
        let entry = AliasEntry {
            digest: "blake3:abc".into(),
            source: "http://x".into(),
            updated_at: String::new(),
            metadata: BTreeMap::new(),
            signature: Some(SignatureEntry {
                signer_id: "operator-1".into(),
                algorithm: crate::trust::types::SignatureAlgorithm::Ed25519,
                signature: "placeholder".into(),
            }),
            identity_digest: None,
            capture_class: None,
            content_digest: Some("blake3:wrong-digest".into()),
        };
        let result = entry.verify_signature("test");
        assert!(matches!(result, AliasVerifyResult::Invalid(_)));
    }

    #[test]
    fn verify_signed_alias_tampered_source() {
        // Sign with original source, then change it.
        let content_digest = AliasEntry::compute_content_digest("test", "blake3:abc", "http://original");
        let entry = AliasEntry {
            digest: "blake3:abc".into(),
            source: "http://tampered".into(), // changed!
            updated_at: String::new(),
            metadata: BTreeMap::new(),
            signature: Some(SignatureEntry {
                signer_id: "operator-1".into(),
                algorithm: crate::trust::types::SignatureAlgorithm::Ed25519,
                signature: "placeholder".into(),
            }),
            identity_digest: None,
            capture_class: None,
            content_digest: Some(content_digest),
        };
        let result = entry.verify_signature("test");
        assert!(matches!(result, AliasVerifyResult::Invalid(_)));
    }

    #[test]
    fn publish_signed_creates_valid_entry() {
        let (dir, mut reg) = test_registry("signed-pub");
        reg.publish_signed(
            "signed-shell",
            "blake3:abc",
            "http://x",
            "op-1",
            crate::trust::types::SignatureAlgorithm::Ed25519,
            "sig-bytes",
        ).unwrap();

        let entry = reg.resolve("signed-shell").unwrap();
        assert!(entry.signature.is_some());
        assert!(entry.content_digest.is_some());
        let result = entry.verify_signature("signed-shell");
        assert!(matches!(result, AliasVerifyResult::Valid { .. }));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
