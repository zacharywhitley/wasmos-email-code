//! F1.5 — Compute-backed filesystem realization and proof.
//!
//! A compute-backed filesystem is realized by invoking a wasm component
//! that provides filesystem semantics. Instead of reading from a host
//! directory or synthetic tree, file operations become compute invocations.
//!
//! This connects the filesystem arc (F1) to the compute arc (S5):
//!   - The component exposes a filesystem interface contract
//!   - Each file operation maps to a compute invocation
//!   - Failures are classified using InvocationStatus
//!   - Trust policy governs which components can back filesystems
//!
//! Interface contract: "wasmmachine:filesystem/provider"
//!   Operations:
//!     - list(path) → [entry]
//!     - read(path) → bytes
//!     - write(path, bytes) → ok
//!     - delete(path) → ok
//!     - mkdir(path) → ok
//!     - stat(path) → metadata
//!
//! Doctrine:
//!   - The component is the source of truth for backing content
//!   - Realization materializes a snapshot from the component
//!   - Writes can either accumulate in overlay or be forwarded to component
//!   - Component invocation failures map to filesystem errors explicitly

use std::collections::BTreeMap;
use crate::invoke::*;

// ----------------------------------------------------------------
// Interface contract
// ----------------------------------------------------------------

/// The interface a wasm component must expose to back a filesystem.
pub const FS_PROVIDER_INTERFACE: &str = "wasmmachine:filesystem/provider";

/// Operations defined by the filesystem provider interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FsOperation {
    /// List entries in a directory.
    List,
    /// Read file content.
    Read,
    /// Write file content.
    Write,
    /// Delete a file or directory.
    Delete,
    /// Create a directory.
    Mkdir,
    /// Get file/directory metadata.
    Stat,
}

impl FsOperation {
    pub fn name(&self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Read => "read",
            Self::Write => "write",
            Self::Delete => "delete",
            Self::Mkdir => "mkdir",
            Self::Stat => "stat",
        }
    }

    pub fn is_read_only(&self) -> bool {
        matches!(self, Self::List | Self::Read | Self::Stat)
    }
}

// ----------------------------------------------------------------
// Request / response encoding
// ----------------------------------------------------------------

/// Encode a filesystem operation request as invocation input.
///
/// Format: JSON for simplicity and inspectability.
/// Real implementations would use a compact binary format.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FsRequest {
    pub operation: FsOperation,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Vec<u8>>,
}

impl FsRequest {
    pub fn list(path: &str) -> Self {
        Self { operation: FsOperation::List, path: path.into(), content: None }
    }

    pub fn read(path: &str) -> Self {
        Self { operation: FsOperation::Read, path: path.into(), content: None }
    }

    pub fn write(path: &str, content: Vec<u8>) -> Self {
        Self { operation: FsOperation::Write, path: path.into(), content: Some(content) }
    }

    pub fn delete(path: &str) -> Self {
        Self { operation: FsOperation::Delete, path: path.into(), content: None }
    }

    pub fn mkdir(path: &str) -> Self {
        Self { operation: FsOperation::Mkdir, path: path.into(), content: None }
    }

    pub fn stat(path: &str) -> Self {
        Self { operation: FsOperation::Stat, path: path.into(), content: None }
    }

    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }
}

/// A directory entry returned by the list operation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FsEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// File metadata returned by the stat operation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FsMetadata {
    pub path: String,
    pub exists: bool,
    pub is_dir: bool,
    pub size: u64,
}

/// Decode a list response.
pub fn decode_list_response(data: &[u8]) -> Result<Vec<FsEntry>, String> {
    serde_json::from_slice(data).map_err(|e| format!("decode list: {}", e))
}

/// Decode a stat response.
pub fn decode_stat_response(data: &[u8]) -> Result<FsMetadata, String> {
    serde_json::from_slice(data).map_err(|e| format!("decode stat: {}", e))
}

// ----------------------------------------------------------------
// Invocation mapping
// ----------------------------------------------------------------

/// Build a ComputeInvocationSpec from a filesystem request.
pub fn fs_to_invocation(
    attachment: &str,
    request: &FsRequest,
) -> ComputeInvocationSpec {
    ComputeInvocationSpec {
        attachment: attachment.into(),
        interface: FS_PROVIDER_INTERFACE.into(),
        operation: request.operation.name().into(),
        input: request.encode(),
        config: BTreeMap::new(),
        transport: InvocationTransport::DirectEndpoint,
    }
}

// ----------------------------------------------------------------
// Filesystem error mapping
// ----------------------------------------------------------------

/// Map a compute invocation failure to a filesystem-level error.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FsError {
    /// File or directory not found.
    NotFound,
    /// Permission denied (trust failure).
    PermissionDenied,
    /// Operation timed out.
    Timeout,
    /// Backend component error.
    BackendError { detail: String },
    /// Interface/contract violation.
    ContractError { detail: String },
    /// Transport failure.
    TransportError,
}

impl FsError {
    pub fn name(&self) -> &'static str {
        match self {
            Self::NotFound => "not-found",
            Self::PermissionDenied => "permission-denied",
            Self::Timeout => "timeout",
            Self::BackendError { .. } => "backend-error",
            Self::ContractError { .. } => "contract-error",
            Self::TransportError => "transport-error",
        }
    }
}

/// Map invocation status to filesystem error.
pub fn invocation_to_fs_error(
    status: InvocationStatus,
    detail: Option<&str>,
) -> Option<FsError> {
    match status {
        InvocationStatus::Success => None,
        InvocationStatus::Unreachable => Some(FsError::TransportError),
        InvocationStatus::Timeout => Some(FsError::Timeout),
        InvocationStatus::ExecutionError => Some(FsError::BackendError {
            detail: detail.unwrap_or("execution error").into(),
        }),
        InvocationStatus::ContractViolation => Some(FsError::ContractError {
            detail: detail.unwrap_or("contract violation").into(),
        }),
        InvocationStatus::TransportError => Some(FsError::TransportError),
        InvocationStatus::Unauthorized
        | InvocationStatus::Untrusted
        | InvocationStatus::VerificationFailed => Some(FsError::PermissionDenied),
    }
}

// ----------------------------------------------------------------
// Compute-backed provider
// ----------------------------------------------------------------

/// A mock/testable compute filesystem provider.
///
/// In production, this would dispatch to an actual wasm runtime.
/// For testing, it operates on an in-memory file tree.
#[derive(Debug, Clone)]
pub struct ComputeFsProvider {
    /// Compute attachment name.
    pub attachment: String,
    /// Endpoint identifier.
    pub endpoint: String,
    /// Component identity.
    pub component: String,
    /// In-memory file tree (path → content).
    files: BTreeMap<String, Vec<u8>>,
}

impl ComputeFsProvider {
    pub fn new(attachment: &str, endpoint: &str, component: &str) -> Self {
        Self {
            attachment: attachment.into(),
            endpoint: endpoint.into(),
            component: component.into(),
            files: BTreeMap::new(),
        }
    }

    /// Seed the provider with initial content.
    pub fn seed(&mut self, path: &str, content: Vec<u8>) {
        self.files.insert(path.into(), content);
    }

    /// Execute a filesystem request, returning an invocation outcome.
    pub fn invoke(&mut self, request: &FsRequest) -> ComputeInvocationOutcome {
        let t0 = std::time::Instant::now();
        let result = match request.operation {
            FsOperation::List => self.do_list(&request.path),
            FsOperation::Read => self.do_read(&request.path),
            FsOperation::Write => self.do_write(&request.path, request.content.as_deref()),
            FsOperation::Delete => self.do_delete(&request.path),
            FsOperation::Mkdir => self.do_mkdir(&request.path),
            FsOperation::Stat => self.do_stat(&request.path),
        };
        let duration = t0.elapsed().as_millis() as u64;

        match result {
            Ok(data) => ComputeInvocationOutcome::success(data, duration),
            Err(msg) => ComputeInvocationOutcome::failure(
                InvocationStatus::ExecutionError, &msg, duration,
            ),
        }
    }

    fn do_list(&self, path: &str) -> Result<Vec<u8>, String> {
        let prefix = if path.ends_with('/') { path.to_string() } else { format!("{}/", path) };
        let mut entries = Vec::new();
        let mut seen_dirs = std::collections::HashSet::new();

        for (file_path, content) in &self.files {
            if file_path.starts_with(&prefix) {
                let relative = &file_path[prefix.len()..];
                if let Some(slash) = relative.find('/') {
                    let dir_name = &relative[..slash];
                    if seen_dirs.insert(dir_name.to_string()) {
                        entries.push(FsEntry {
                            name: dir_name.into(),
                            is_dir: true,
                            size: 0,
                        });
                    }
                } else {
                    entries.push(FsEntry {
                        name: relative.into(),
                        is_dir: false,
                        size: content.len() as u64,
                    });
                }
            }
        }

        serde_json::to_vec(&entries).map_err(|e| format!("serialize: {}", e))
    }

    fn do_read(&self, path: &str) -> Result<Vec<u8>, String> {
        self.files.get(path)
            .cloned()
            .ok_or_else(|| format!("not found: {}", path))
    }

    fn do_write(&mut self, path: &str, content: Option<&[u8]>) -> Result<Vec<u8>, String> {
        let data = content.ok_or("write requires content")?;
        self.files.insert(path.into(), data.to_vec());
        Ok(b"ok".to_vec())
    }

    fn do_delete(&mut self, path: &str) -> Result<Vec<u8>, String> {
        // Delete file or all entries under directory prefix
        let removed: Vec<String> = self.files.keys()
            .filter(|k| *k == path || k.starts_with(&format!("{}/", path)))
            .cloned()
            .collect();
        if removed.is_empty() {
            return Err(format!("not found: {}", path));
        }
        for key in &removed {
            self.files.remove(key);
        }
        Ok(b"ok".to_vec())
    }

    fn do_mkdir(&mut self, _path: &str) -> Result<Vec<u8>, String> {
        // Directories are implicit in the file tree
        Ok(b"ok".to_vec())
    }

    fn do_stat(&self, path: &str) -> Result<Vec<u8>, String> {
        let meta = if let Some(content) = self.files.get(path) {
            FsMetadata {
                path: path.into(),
                exists: true,
                is_dir: false,
                size: content.len() as u64,
            }
        } else {
            // Check if any files exist under this path (directory check)
            let prefix = format!("{}/", path);
            let has_children = self.files.keys().any(|k| k.starts_with(&prefix));
            FsMetadata {
                path: path.into(),
                exists: has_children,
                is_dir: has_children,
                size: 0,
            }
        };
        serde_json::to_vec(&meta).map_err(|e| format!("serialize: {}", e))
    }

    /// Materialize the provider's current state as a file map.
    /// Used for realization: snapshot the component's FS into overlay base.
    pub fn materialize(&self, mount_prefix: &str) -> BTreeMap<String, Vec<u8>> {
        let mut result = BTreeMap::new();
        for (path, content) in &self.files {
            let guest_path = format!(
                "{}/{}",
                mount_prefix.trim_end_matches('/'),
                path.trim_start_matches('/'),
            );
            result.insert(guest_path, content.clone());
        }
        result
    }
}

// ----------------------------------------------------------------
// Compute-backed realization
// ----------------------------------------------------------------

/// Result of realizing a compute-backed filesystem.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ComputeFsRealization {
    /// Whether realization succeeded.
    pub success: bool,
    /// Attachment name.
    pub attachment: String,
    /// Endpoint used.
    pub endpoint: String,
    /// Component identity.
    pub component: String,
    /// Number of files materialized.
    pub file_count: usize,
    /// Total bytes.
    pub total_bytes: u64,
    /// Content digest.
    pub content_digest: String,
    /// Error if failed.
    pub error: Option<String>,
    /// Invocation records for audit.
    pub invocation_count: u32,
}

impl ComputeFsRealization {
    pub fn explain(&self) -> String {
        if self.success {
            format!(
                "compute-fs: {} via {} ({} files, {} bytes, {} invocations, digest={})",
                self.attachment, self.endpoint,
                self.file_count, self.total_bytes,
                self.invocation_count,
                &self.content_digest[..16.min(self.content_digest.len())],
            )
        } else {
            format!(
                "compute-fs failed: {} — {}",
                self.attachment,
                self.error.as_deref().unwrap_or("unknown"),
            )
        }
    }
}

/// Realize a compute-backed filesystem by materializing its contents.
///
/// Invokes the provider's list + read operations to snapshot the
/// current state into a file map suitable for overlay initialization.
pub fn realize_compute_backed(
    provider: &ComputeFsProvider,
    mount_point: &str,
) -> ComputeFsRealization {
    let files = provider.materialize(mount_point);
    let total_bytes: u64 = files.values().map(|v| v.len() as u64).sum();

    let mut hasher = blake3::Hasher::new();
    for (path, content) in &files {
        hasher.update(path.as_bytes());
        hasher.update(content);
    }
    let digest = hasher.finalize().to_hex().to_string();

    ComputeFsRealization {
        success: true,
        attachment: provider.attachment.clone(),
        endpoint: provider.endpoint.clone(),
        component: provider.component.clone(),
        file_count: files.len(),
        total_bytes,
        content_digest: digest,
        error: None,
        invocation_count: 1, // materialize is conceptually one bulk read
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn test_provider() -> ComputeFsProvider {
        let mut p = ComputeFsProvider::new(
            "compute.storage",
            "node-a/runtime-1",
            "sha256:fs-component",
        );
        p.seed("/data/config.json", br#"{"port":8080}"#.to_vec());
        p.seed("/data/readme.txt", b"hello world".to_vec());
        p.seed("/data/sub/nested.txt", b"nested content".to_vec());
        p
    }

    // -- Interface contract --

    #[test]
    fn fs_operations_classified() {
        assert!(FsOperation::List.is_read_only());
        assert!(FsOperation::Read.is_read_only());
        assert!(FsOperation::Stat.is_read_only());
        assert!(!FsOperation::Write.is_read_only());
        assert!(!FsOperation::Delete.is_read_only());
        assert!(!FsOperation::Mkdir.is_read_only());
    }

    // -- Invocation mapping --

    #[test]
    fn request_maps_to_invocation() {
        let req = FsRequest::read("/data/config.json");
        let spec = fs_to_invocation("compute.storage", &req);

        assert_eq!(spec.attachment, "compute.storage");
        assert_eq!(spec.interface, FS_PROVIDER_INTERFACE);
        assert_eq!(spec.operation, "read");
        assert!(!spec.input.is_empty());
        assert!(spec.validate().is_ok());
    }

    // -- Provider: read --

    #[test]
    fn provider_read_file() {
        let mut provider = test_provider();
        let req = FsRequest::read("/data/config.json");
        let outcome = provider.invoke(&req);

        assert!(outcome.status.is_success());
        assert_eq!(outcome.output.as_deref(), Some(br#"{"port":8080}"#.as_ref()));
    }

    #[test]
    fn provider_read_not_found() {
        let mut provider = test_provider();
        let req = FsRequest::read("/data/missing.txt");
        let outcome = provider.invoke(&req);

        assert_eq!(outcome.status, InvocationStatus::ExecutionError);
        assert!(outcome.error.as_deref().unwrap().contains("not found"));
    }

    // -- Provider: list --

    #[test]
    fn provider_list_directory() {
        let mut provider = test_provider();
        let req = FsRequest::list("/data");
        let outcome = provider.invoke(&req);

        assert!(outcome.status.is_success());
        let entries = decode_list_response(outcome.output.as_deref().unwrap()).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();

        assert!(names.contains(&"config.json"));
        assert!(names.contains(&"readme.txt"));
        assert!(names.contains(&"sub"));
    }

    // -- Provider: write --

    #[test]
    fn provider_write_and_read_back() {
        let mut provider = test_provider();

        let write_req = FsRequest::write("/data/new.txt", b"new content".to_vec());
        let outcome = provider.invoke(&write_req);
        assert!(outcome.status.is_success());

        let read_req = FsRequest::read("/data/new.txt");
        let outcome = provider.invoke(&read_req);
        assert!(outcome.status.is_success());
        assert_eq!(outcome.output.as_deref(), Some(b"new content".as_ref()));
    }

    // -- Provider: delete --

    #[test]
    fn provider_delete_file() {
        let mut provider = test_provider();

        let del_req = FsRequest::delete("/data/readme.txt");
        let outcome = provider.invoke(&del_req);
        assert!(outcome.status.is_success());

        let read_req = FsRequest::read("/data/readme.txt");
        let outcome = provider.invoke(&read_req);
        assert_eq!(outcome.status, InvocationStatus::ExecutionError);
    }

    // -- Provider: stat --

    #[test]
    fn provider_stat_file() {
        let mut provider = test_provider();
        let req = FsRequest::stat("/data/config.json");
        let outcome = provider.invoke(&req);

        assert!(outcome.status.is_success());
        let meta = decode_stat_response(outcome.output.as_deref().unwrap()).unwrap();
        assert!(meta.exists);
        assert!(!meta.is_dir);
        assert_eq!(meta.size, 13); // {"port":8080}
    }

    #[test]
    fn provider_stat_directory() {
        let mut provider = test_provider();
        let req = FsRequest::stat("/data/sub");
        let outcome = provider.invoke(&req);

        assert!(outcome.status.is_success());
        let meta = decode_stat_response(outcome.output.as_deref().unwrap()).unwrap();
        assert!(meta.exists);
        assert!(meta.is_dir);
    }

    // -- Error mapping --

    #[test]
    fn invocation_errors_map_to_fs_errors() {
        assert!(invocation_to_fs_error(InvocationStatus::Success, None).is_none());
        assert_eq!(
            invocation_to_fs_error(InvocationStatus::Timeout, None).unwrap().name(),
            "timeout",
        );
        assert_eq!(
            invocation_to_fs_error(InvocationStatus::Unauthorized, None).unwrap().name(),
            "permission-denied",
        );
        assert_eq!(
            invocation_to_fs_error(InvocationStatus::Unreachable, None).unwrap().name(),
            "transport-error",
        );
        assert_eq!(
            invocation_to_fs_error(InvocationStatus::ExecutionError, Some("panic")).unwrap().name(),
            "backend-error",
        );
    }

    // -- Materialization --

    #[test]
    fn provider_materializes_to_guest_paths() {
        let provider = test_provider();
        let files = provider.materialize("/mnt/compute");

        assert!(files.contains_key("/mnt/compute/data/config.json"));
        assert!(files.contains_key("/mnt/compute/data/readme.txt"));
        assert!(files.contains_key("/mnt/compute/data/sub/nested.txt"));
        assert_eq!(files["/mnt/compute/data/readme.txt"], b"hello world");
    }

    // -- Realization --

    #[test]
    fn realize_compute_backed_succeeds() {
        let provider = test_provider();
        let result = realize_compute_backed(&provider, "/mnt/compute");

        assert!(result.success);
        assert_eq!(result.attachment, "compute.storage");
        assert_eq!(result.endpoint, "node-a/runtime-1");
        assert_eq!(result.file_count, 3);
        assert!(result.total_bytes > 0);
        assert!(!result.content_digest.is_empty());
    }

    #[test]
    fn realize_empty_provider() {
        let provider = ComputeFsProvider::new("empty", "ep", "sha256:empty");
        let result = realize_compute_backed(&provider, "/mnt/empty");

        assert!(result.success);
        assert_eq!(result.file_count, 0);
    }

    // -- Realization → overlay integration --

    #[test]
    fn realize_into_overlay_and_modify() {
        let provider = test_provider();
        let files = provider.materialize("/mnt/compute");

        let mut overlay = crate::fs_overlay::WritableOverlay::new(
            "compute-fs",
            "/mnt/compute",
            crate::fs_overlay::PersistencePolicy::Persistent,
            files,
        );

        // Read base content via overlay
        let content = overlay.read_file("/mnt/compute/data/config.json").unwrap();
        assert_eq!(content, br#"{"port":8080}"#);

        // Write through overlay
        overlay.write_file("/mnt/compute/data/config.json", br#"{"port":9090}"#.to_vec());
        let updated = overlay.read_file("/mnt/compute/data/config.json").unwrap();
        assert_eq!(updated, br#"{"port":9090}"#);

        // Base unchanged
        assert_eq!(overlay.delta_count(), 1);
    }

    // -- Explain --

    #[test]
    fn realization_explain_readable() {
        let provider = test_provider();
        let result = realize_compute_backed(&provider, "/mnt/compute");
        let explain = result.explain();

        assert!(explain.contains("compute.storage"));
        assert!(explain.contains("node-a/runtime-1"));
        assert!(explain.contains("3 files"));
    }

    // -- Full pipeline: compute → realization → overlay → cpio --

    #[test]
    fn full_compute_to_cpio_pipeline() {
        let provider = test_provider();
        let files = provider.materialize("/mnt/compute");

        let mut overlay = crate::fs_overlay::WritableOverlay::new(
            "compute-fs", "/mnt/compute",
            crate::fs_overlay::PersistencePolicy::Persistent,
            files,
        );
        overlay.write_file("/mnt/compute/data/extra.txt", b"from guest".to_vec());

        // Collect effective state for injection
        let mut injection_files = BTreeMap::new();
        for path in overlay.list_files() {
            if let Some(content) = overlay.read_file(&path) {
                injection_files.insert(path, content.to_vec());
            }
        }

        // Build cpio
        let cpio = crate::initramfs::build_with_filesystem(
            b"busybox", &[], &injection_files,
        );
        let entries = crate::initramfs::list_cpio_entries(&cpio);
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();

        // Verify compute-backed files in cpio
        assert!(names.contains(&"mnt/compute/data/config.json"));
        assert!(names.contains(&"mnt/compute/data/readme.txt"));
        assert!(names.contains(&"mnt/compute/data/sub/nested.txt"));
        assert!(names.contains(&"mnt/compute/data/extra.txt"));
    }
}
