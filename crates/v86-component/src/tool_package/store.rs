//! T2.0 — Content-addressed tool store.
//!
//! Tools are stored by digest, not by name or path. The store
//! is the source of truth for what artifacts exist. The index
//! tracks which tools are installed and where they project.

use std::collections::BTreeMap;
use super::manifest::ToolManifest;

// ================================================================
// Store
// ================================================================

/// Content-addressed tool store.
///
/// In production this would be backed by ~/.wasmmachine/store/.
/// For testing and proof infrastructure, it's in-memory.
#[derive(Debug, Clone)]
pub struct ToolStore {
    /// Manifests indexed by package digest.
    manifests: BTreeMap<String, ToolManifest>,
    /// Component blobs indexed by digest (simulated as byte lengths).
    blobs: BTreeMap<String, usize>,
    /// Installed tools: name → digest.
    installed: BTreeMap<String, String>,
    /// PATH projections: path → tool name.
    path_entries: BTreeMap<String, String>,
}

impl ToolStore {
    pub fn new() -> Self {
        Self {
            manifests: BTreeMap::new(),
            blobs: BTreeMap::new(),
            installed: BTreeMap::new(),
            path_entries: BTreeMap::new(),
        }
    }

    /// Check if a blob exists in the store.
    pub fn has_blob(&self, digest: &str) -> bool {
        self.blobs.contains_key(digest)
    }

    /// Store a blob (content-addressed).
    pub fn put_blob(&mut self, digest: &str, size: usize) {
        self.blobs.insert(digest.into(), size);
    }

    /// Store a manifest.
    pub fn put_manifest(&mut self, manifest: &ToolManifest) {
        self.manifests.insert(manifest.digest.clone(), manifest.clone());
    }

    /// Get a manifest by package digest.
    pub fn get_manifest(&self, digest: &str) -> Option<&ToolManifest> {
        self.manifests.get(digest)
    }

    /// Mark a tool as installed (name → digest).
    pub fn mark_installed(&mut self, name: &str, digest: &str) {
        self.installed.insert(name.into(), digest.into());
    }

    /// Check if a tool is installed by name.
    pub fn is_installed(&self, name: &str) -> bool {
        self.installed.contains_key(name)
    }

    /// Get the digest for an installed tool.
    pub fn installed_digest(&self, name: &str) -> Option<&str> {
        self.installed.get(name).map(|s| s.as_str())
    }

    /// Get the manifest for an installed tool by name.
    pub fn installed_manifest(&self, name: &str) -> Option<&ToolManifest> {
        self.installed_digest(name)
            .and_then(|d| self.get_manifest(d))
    }

    /// Add a PATH projection.
    pub fn add_path_entry(&mut self, path: &str, tool_name: &str) {
        self.path_entries.insert(path.into(), tool_name.into());
    }

    /// Resolve a command name to a tool via PATH entries.
    pub fn resolve_command(&self, command: &str) -> Option<&ToolManifest> {
        // Try direct path match first
        if let Some(tool_name) = self.path_entries.get(command) {
            return self.installed_manifest(tool_name);
        }
        // Try /bin/<command>
        let bin_path = format!("/bin/{}", command);
        if let Some(tool_name) = self.path_entries.get(&bin_path) {
            return self.installed_manifest(tool_name);
        }
        // Try installed tool name directly
        self.installed_manifest(command)
    }

    /// List all installed tools.
    pub fn list_installed(&self) -> Vec<(&str, &ToolManifest)> {
        self.installed.iter()
            .filter_map(|(name, digest)| {
                self.manifests.get(digest).map(|m| (name.as_str(), m))
            })
            .collect()
    }

    /// List all PATH entries.
    pub fn list_path_entries(&self) -> Vec<(&str, &str)> {
        self.path_entries.iter()
            .map(|(path, name)| (path.as_str(), name.as_str()))
            .collect()
    }

    /// Remove a tool.
    pub fn remove_tool(&mut self, name: &str) -> bool {
        if let Some(digest) = self.installed.remove(name) {
            // Remove PATH entries for this tool
            self.path_entries.retain(|_, n| n != name);
            // Don't remove manifest/blob — other installs may reference them
            true
        } else {
            false
        }
    }

    /// Number of installed tools.
    pub fn installed_count(&self) -> usize {
        self.installed.len()
    }

    /// Number of blobs in store.
    pub fn blob_count(&self) -> usize {
        self.blobs.len()
    }

    /// Export the installed tool index as JSON.
    pub fn export_index(&self) -> String {
        let entries: Vec<IndexEntry> = self.installed.iter()
            .filter_map(|(name, digest)| {
                self.manifests.get(digest).map(|m| IndexEntry {
                    name: name.clone(),
                    version: m.version.clone(),
                    digest: digest.clone(),
                    path: m.projection.path.clone(),
                })
            })
            .collect();
        serde_json::to_string_pretty(&entries).unwrap_or_default()
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct IndexEntry {
    name: String,
    version: String,
    digest: String,
    path: String,
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::manifest::*;

    #[test]
    fn empty_store() {
        let store = ToolStore::new();
        assert_eq!(store.installed_count(), 0);
        assert_eq!(store.blob_count(), 0);
        assert!(!store.is_installed("jq"));
    }

    #[test]
    fn put_and_get_manifest() {
        let mut store = ToolStore::new();
        let m = jq_manifest();
        store.put_manifest(&m);
        let got = store.get_manifest(&m.digest).unwrap();
        assert_eq!(got.name, "jq");
    }

    #[test]
    fn put_and_check_blob() {
        let mut store = ToolStore::new();
        store.put_blob("sha256:abc123", 1024);
        assert!(store.has_blob("sha256:abc123"));
        assert!(!store.has_blob("sha256:missing"));
    }

    #[test]
    fn install_and_resolve() {
        let mut store = ToolStore::new();
        let m = jq_manifest();
        store.put_manifest(&m);
        store.put_blob(&m.entrypoint.component, 134_000);
        store.mark_installed("jq", &m.digest);
        store.add_path_entry("/bin/jq", "jq");

        assert!(store.is_installed("jq"));
        assert_eq!(store.installed_count(), 1);

        // Resolve by command name
        let resolved = store.resolve_command("jq").unwrap();
        assert_eq!(resolved.name, "jq");

        // Resolve by full path
        let resolved = store.resolve_command("/bin/jq").unwrap();
        assert_eq!(resolved.name, "jq");
    }

    #[test]
    fn bundle_projects_multiple_commands() {
        let mut store = ToolStore::new();
        let m = coreutils_manifest();
        store.put_manifest(&m);
        store.put_blob(&m.entrypoint.component, 500_000);
        store.mark_installed("coreutils", &m.digest);

        // Project main command + additional commands
        store.add_path_entry("/bin/coreutils", "coreutils");
        for cmd in &m.entrypoint.additional_commands {
            store.add_path_entry(&format!("/bin/{}", cmd), "coreutils");
        }

        // All resolve to coreutils
        assert_eq!(store.resolve_command("cat").unwrap().name, "coreutils");
        assert_eq!(store.resolve_command("wc").unwrap().name, "coreutils");
        assert_eq!(store.resolve_command("echo").unwrap().name, "coreutils");
    }

    #[test]
    fn list_installed() {
        let mut store = ToolStore::new();
        let jq = jq_manifest();
        let cu = coreutils_manifest();
        store.put_manifest(&jq);
        store.put_manifest(&cu);
        store.mark_installed("jq", &jq.digest);
        store.mark_installed("coreutils", &cu.digest);

        let list = store.list_installed();
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn remove_tool() {
        let mut store = ToolStore::new();
        let m = jq_manifest();
        store.put_manifest(&m);
        store.mark_installed("jq", &m.digest);
        store.add_path_entry("/bin/jq", "jq");

        assert!(store.remove_tool("jq"));
        assert!(!store.is_installed("jq"));
        assert!(store.resolve_command("jq").is_none());
        assert_eq!(store.installed_count(), 0);

        // Manifest still in store (content-addressed, not garbage collected)
        assert!(store.get_manifest(&m.digest).is_some());
    }

    #[test]
    fn remove_nonexistent_returns_false() {
        let mut store = ToolStore::new();
        assert!(!store.remove_tool("nothing"));
    }

    #[test]
    fn export_index() {
        let mut store = ToolStore::new();
        let m = jq_manifest();
        store.put_manifest(&m);
        store.mark_installed("jq", &m.digest);

        let json = store.export_index();
        assert!(json.contains("\"name\": \"jq\""));
        assert!(json.contains("\"version\": \"1.7.1\""));
        assert!(json.contains("\"path\": \"/bin/jq\""));
    }

    #[test]
    fn unresolvable_command() {
        let store = ToolStore::new();
        assert!(store.resolve_command("jq").is_none());
        assert!(store.resolve_command("/bin/jq").is_none());
    }
}
