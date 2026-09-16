//! T1.5 — Canonical capability semantics.
//!
//! Defines the single semantic model that all adapters and tools
//! must converge to. No tool-specific output shapes. No adapter-
//! specific error categories.
//!
//! Doctrine:
//!   For any operation, regardless of adapter or tool, the observable
//!   result conforms to a single canonical schema and error model.

use std::collections::BTreeMap;

// ================================================================
// N3 — Global error taxonomy
// ================================================================

/// Canonical error class for any capability operation.
///
/// Adapters map their internal errors into these categories.
/// Tools never invent new categories.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanonicalError {
    // -- Policy denials --
    /// Operation denied by capability policy.
    DeniedPolicy { reason: String },
    /// Operation denied by filesystem path policy.
    DeniedFilesystem { path: String, reason: String },
    /// Operation denied by network host policy.
    DeniedNetwork { host: String, reason: String },
    /// Operation denied by repository policy.
    DeniedRepository { subcommand: String, reason: String },

    // -- Not found --
    /// Filesystem path does not exist.
    NotFoundPath { path: String },
    /// Repository does not exist at path.
    NotFoundRepo { path: String },
    /// Git ref (branch, tag, commit) not found.
    NotFoundRef { ref_name: String },
    /// Network resource not found (HTTP 404).
    NotFoundRemote { url: String },

    // -- State conflicts --
    /// Operation conflicts with current state (e.g., dirty worktree).
    ConflictState { detail: String },
    /// Input validation failed.
    InvalidInput { field: String, reason: String },

    // -- Transport/execution --
    /// Operation timed out.
    Timeout { timeout_ms: u64 },
    /// Network endpoint unreachable.
    Unreachable { endpoint: String },
    /// Internal error in adapter or runtime.
    InternalError { detail: String },
}

impl CanonicalError {
    pub fn category(&self) -> &'static str {
        match self {
            Self::DeniedPolicy { .. } | Self::DeniedFilesystem { .. }
            | Self::DeniedNetwork { .. } | Self::DeniedRepository { .. } => "denied",
            Self::NotFoundPath { .. } | Self::NotFoundRepo { .. }
            | Self::NotFoundRef { .. } | Self::NotFoundRemote { .. } => "not_found",
            Self::ConflictState { .. } | Self::InvalidInput { .. } => "conflict",
            Self::Timeout { .. } | Self::Unreachable { .. } => "transport",
            Self::InternalError { .. } => "internal",
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::DeniedPolicy { .. } => "denied.policy",
            Self::DeniedFilesystem { .. } => "denied.filesystem",
            Self::DeniedNetwork { .. } => "denied.network",
            Self::DeniedRepository { .. } => "denied.repository",
            Self::NotFoundPath { .. } => "not_found.path",
            Self::NotFoundRepo { .. } => "not_found.repo",
            Self::NotFoundRef { .. } => "not_found.ref",
            Self::NotFoundRemote { .. } => "not_found.remote",
            Self::ConflictState { .. } => "conflict.state",
            Self::InvalidInput { .. } => "invalid.input",
            Self::Timeout { .. } => "timeout",
            Self::Unreachable { .. } => "unreachable",
            Self::InternalError { .. } => "internal.error",
        }
    }
}

// ================================================================
// N4 — Canonical result shape
// ================================================================

/// The single result shape for all capability operations.
///
/// Every adapter must produce this. No tool-specific output shapes.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CanonicalResult {
    /// Operation succeeded or failed.
    pub status: ResultStatus,
    /// Primary output data (text, JSON, binary-as-base64).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    /// Error details (if status != success).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<CanonicalError>,
    /// Execution metadata (always present).
    pub metadata: ResultMetadata,
}

/// Result status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultStatus {
    Success,
    Error,
    Denied,
}

/// Metadata attached to every result.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResultMetadata {
    /// Which adapter executed this.
    pub adapter: String,
    /// Capability kind.
    pub capability: String,
    /// Operation name (tool name or subcommand).
    pub operation: String,
    /// Duration in milliseconds (if measurable).
    #[serde(default)]
    pub duration_ms: u64,
    /// Additional adapter-specific metadata.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, String>,
}

// ================================================================
// N1 — Network fetch canonical schema
// ================================================================

/// Canonical HTTP response shape.
///
/// Both wasi-http and curl-component must produce this.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CanonicalHttpResponse {
    /// HTTP status code.
    pub status: u16,
    /// Response headers (normalized: lowercase keys).
    pub headers: BTreeMap<String, String>,
    /// Response body (text).
    pub body: String,
    /// Whether body was truncated.
    pub truncated: bool,
    /// Original body size before truncation.
    pub body_size: usize,
}

/// Canonical HTTP request parameters.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CanonicalHttpRequest {
    pub url: String,
    pub method: String,
    /// Headers (normalized: lowercase keys).
    pub headers: BTreeMap<String, String>,
    /// Request body.
    #[serde(default)]
    pub body: Option<String>,
    /// Timeout in milliseconds.
    pub timeout_ms: u64,
    /// Follow redirects.
    pub follow_redirects: bool,
    /// Max redirects to follow.
    pub max_redirects: u32,
}

impl Default for CanonicalHttpRequest {
    fn default() -> Self {
        Self {
            url: String::new(),
            method: "GET".into(),
            headers: BTreeMap::new(),
            body: None,
            timeout_ms: 30_000,
            follow_redirects: true,
            max_redirects: 10,
        }
    }
}

/// Normalize HTTP headers: lowercase all keys, merge duplicates.
pub fn normalize_headers(headers: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut normalized = BTreeMap::new();
    for (k, v) in headers {
        let key = k.to_lowercase();
        normalized.entry(key).and_modify(|existing: &mut String| {
            existing.push_str(", ");
            existing.push_str(v);
        }).or_insert_with(|| v.clone());
    }
    normalized
}

/// Canonical HTTP error taxonomy.
pub fn classify_http_error(status: u16, detail: &str) -> CanonicalError {
    match status {
        0 => {
            if detail.contains("timeout") {
                CanonicalError::Timeout { timeout_ms: 0 }
            } else if detail.contains("DNS") || detail.contains("resolve") {
                CanonicalError::Unreachable { endpoint: detail.into() }
            } else if detail.contains("refused") || detail.contains("connect") {
                CanonicalError::Unreachable { endpoint: detail.into() }
            } else if detail.contains("TLS") || detail.contains("SSL") || detail.contains("certificate") {
                CanonicalError::Unreachable { endpoint: format!("TLS error: {}", detail) }
            } else {
                CanonicalError::InternalError { detail: detail.into() }
            }
        }
        404 => CanonicalError::NotFoundRemote { url: detail.into() },
        401 | 403 => CanonicalError::DeniedNetwork {
            host: String::new(),
            reason: format!("HTTP {}: {}", status, detail),
        },
        _ if status >= 500 => CanonicalError::InternalError {
            detail: format!("HTTP {}: {}", status, detail),
        },
        _ => CanonicalError::InternalError {
            detail: format!("HTTP {}: {}", status, detail),
        },
    }
}

// ================================================================
// N2 — Diff model (filesystem + repository unified)
// ================================================================

/// Canonical diff entry — works for both filesystem diff and git diff.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CanonicalDiffEntry {
    /// File path relative to root.
    pub path: String,
    /// Change type.
    pub change: DiffChangeType,
    /// Added lines count.
    pub additions: u32,
    /// Removed lines count.
    pub deletions: u32,
    /// Whether the file is binary.
    pub binary: bool,
}

/// Change type in a diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffChangeType {
    Added,
    Removed,
    Modified,
    Renamed,
    Copied,
    TypeChange,
}

impl DiffChangeType {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Modified => "modified",
            Self::Renamed => "renamed",
            Self::Copied => "copied",
            Self::TypeChange => "type_change",
        }
    }
}

/// Canonical status entry — works for both filesystem state and git status.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CanonicalStatusEntry {
    pub path: String,
    pub status: FileStatus,
}

/// File status in working tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Clean,
    Modified,
    Added,
    Deleted,
    Untracked,
    Ignored,
    Conflicted,
}

// ================================================================
// Path normalization
// ================================================================

/// Normalize a path: resolve . and .., ensure absolute, normalize separators.
pub fn normalize_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let is_absolute = path.starts_with('/');

    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => { parts.pop(); }
            p => parts.push(p),
        }
    }

    let joined = parts.join("/");
    if is_absolute {
        format!("/{}", joined)
    } else {
        joined
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // -- N3: Error taxonomy --

    #[test]
    fn error_categories_are_distinct() {
        let errors = vec![
            CanonicalError::DeniedPolicy { reason: "test".into() },
            CanonicalError::DeniedFilesystem { path: "/x".into(), reason: "test".into() },
            CanonicalError::NotFoundPath { path: "/x".into() },
            CanonicalError::NotFoundRepo { path: "/x".into() },
            CanonicalError::ConflictState { detail: "test".into() },
            CanonicalError::Timeout { timeout_ms: 30000 },
            CanonicalError::Unreachable { endpoint: "x".into() },
            CanonicalError::InternalError { detail: "test".into() },
        ];

        let categories: std::collections::HashSet<&str> =
            errors.iter().map(|e| e.category()).collect();
        assert!(categories.contains("denied"));
        assert!(categories.contains("not_found"));
        assert!(categories.contains("conflict"));
        assert!(categories.contains("transport"));
        assert!(categories.contains("internal"));
    }

    #[test]
    fn error_names_are_dotted() {
        let e = CanonicalError::DeniedPolicy { reason: "test".into() };
        assert!(e.name().contains('.'));
    }

    // -- N1: HTTP normalization --

    #[test]
    fn headers_normalized_to_lowercase() {
        let mut headers = BTreeMap::new();
        headers.insert("Content-Type".into(), "text/html".into());
        headers.insert("X-Custom-Header".into(), "value".into());

        let normalized = normalize_headers(&headers);
        assert!(normalized.contains_key("content-type"));
        assert!(normalized.contains_key("x-custom-header"));
        assert!(!normalized.contains_key("Content-Type"));
    }

    #[test]
    fn http_error_classification() {
        assert_eq!(
            classify_http_error(404, "https://example.com/missing").name(),
            "not_found.remote",
        );
        assert_eq!(
            classify_http_error(401, "unauthorized").name(),
            "denied.network",
        );
        assert_eq!(
            classify_http_error(0, "DNS resolution failed").name(),
            "unreachable",
        );
        assert_eq!(
            classify_http_error(0, "connection timeout").name(),
            "timeout",
        );
        assert_eq!(
            classify_http_error(500, "server error").name(),
            "internal.error",
        );
    }

    // -- N2: Diff model --

    #[test]
    fn diff_change_types_named() {
        assert_eq!(DiffChangeType::Added.name(), "added");
        assert_eq!(DiffChangeType::Modified.name(), "modified");
        assert_eq!(DiffChangeType::Removed.name(), "removed");
    }

    #[test]
    fn diff_entry_serializable() {
        let entry = CanonicalDiffEntry {
            path: "src/main.rs".into(),
            change: DiffChangeType::Modified,
            additions: 5,
            deletions: 2,
            binary: false,
        };
        let json = serde_json::to_string(&entry).unwrap();
        let parsed: CanonicalDiffEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.path, "src/main.rs");
        assert_eq!(parsed.change, DiffChangeType::Modified);
    }

    // -- N4: Result shape --

    #[test]
    fn canonical_result_success() {
        let result = CanonicalResult {
            status: ResultStatus::Success,
            data: Some("file content".into()),
            error: None,
            metadata: ResultMetadata {
                adapter: "wasi-filesystem".into(),
                capability: "filesystem.read".into(),
                operation: "read_file".into(),
                duration_ms: 5,
                extra: BTreeMap::new(),
            },
        };
        assert_eq!(result.status, ResultStatus::Success);
        assert!(result.error.is_none());
    }

    #[test]
    fn canonical_result_error() {
        let result = CanonicalResult {
            status: ResultStatus::Error,
            data: None,
            error: Some(CanonicalError::NotFoundPath { path: "/workspace/missing.txt".into() }),
            metadata: ResultMetadata {
                adapter: "wasi-filesystem".into(),
                capability: "filesystem.read".into(),
                operation: "read_file".into(),
                duration_ms: 1,
                extra: BTreeMap::new(),
            },
        };
        assert_eq!(result.status, ResultStatus::Error);
        assert_eq!(result.error.as_ref().unwrap().name(), "not_found.path");
    }

    #[test]
    fn canonical_result_denied() {
        let result = CanonicalResult {
            status: ResultStatus::Denied,
            data: None,
            error: Some(CanonicalError::DeniedPolicy { reason: ".env denied".into() }),
            metadata: ResultMetadata {
                adapter: "policy-gate".into(),
                capability: "filesystem.read".into(),
                operation: "read_file".into(),
                duration_ms: 0,
                extra: BTreeMap::new(),
            },
        };
        assert_eq!(result.status, ResultStatus::Denied);
        assert_eq!(result.error.as_ref().unwrap().category(), "denied");
    }

    // -- Path normalization --

    #[test]
    fn path_normalization() {
        assert_eq!(normalize_path("/workspace/../etc/passwd"), "/etc/passwd");
        assert_eq!(normalize_path("/workspace/./file.txt"), "/workspace/file.txt");
        assert_eq!(normalize_path("/workspace//double//slash"), "/workspace/double/slash");
        assert_eq!(normalize_path("relative/path"), "relative/path");
        assert_eq!(normalize_path("/a/b/c/../../d"), "/a/d");
    }

    #[test]
    fn path_traversal_visible_after_normalization() {
        let raw = "/workspace/../../etc/passwd";
        let normalized = normalize_path(raw);
        assert_eq!(normalized, "/etc/passwd");
        // After normalization, policy can clearly see the escape
        assert!(!normalized.starts_with("/workspace"));
    }

    // -- JSON roundtrip --

    #[test]
    fn canonical_result_json_roundtrip() {
        let result = CanonicalResult {
            status: ResultStatus::Success,
            data: Some("test data".into()),
            error: None,
            metadata: ResultMetadata {
                adapter: "wasi-http".into(),
                capability: "network.fetch".into(),
                operation: "http_request".into(),
                duration_ms: 150,
                extra: {
                    let mut m = BTreeMap::new();
                    m.insert("status_code".into(), "200".into());
                    m
                },
            },
        };
        let json = serde_json::to_string_pretty(&result).unwrap();
        let parsed: CanonicalResult = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.metadata.adapter, "wasi-http");
        assert_eq!(parsed.metadata.extra.get("status_code").map(|s| s.as_str()), Some("200"));
    }
}
