//! Error type mirroring the WIT `doc-error` variants.
//!
//! Every variant here is a proper 1:1 mirror of the shapes in
//! `wit/deps/wasmos-rich-text-doc/rich-text-doc.wit`. When the
//! eventual wasm-hosted provider lands, the host shim between this
//! crate and the WIT boundary is a mechanical field mapping; any
//! divergence here breaks that. Keep it 1:1.
//!
//! Naming: WIT kebab-case → Rust CamelCase for variant names; WIT
//! variant payloads become tuple variants in the Rust enum. `document-id`
//! (the WIT `type document-id = string`) surfaces as `String` on the
//! Rust side — WIT type aliases collapse to their underlying
//! representation in idiomatic Rust.

use thiserror::Error;

/// Why a document verb failed. Mirrors
/// `wasmos:rich-text-doc/rich-text-doc#doc-error`.
///
/// Distinct from `list_documents` legitimately returning zero rows —
/// an error means the call never reached its intended effect.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum DocError {
    /// The requested document does not exist. Surfaced by
    /// `document.get_metadata`, `document.load`,
    /// `document.apply_patch`, `subscription.next` (for a document
    /// deleted mid-subscription), and `delete_document`.
    /// `create_document` never surfaces this — it creates.
    #[error("rich-text-doc: document not found: {0}")]
    NotFound(String),

    /// A wrapping provider (D-016 / D-017 policy layer) refused the
    /// call for the given document. The reference impl does NOT
    /// itself emit this — a wrapping policy provider does.
    #[error("rich-text-doc: permission denied for document: {0}")]
    PermissionDenied(String),

    /// The `apply_patch` failed the optimistic-concurrency check —
    /// the caller's `expected_version` did not match the provider's
    /// current version. The caller reconciles (typically by
    /// reloading, merging, retrying) and re-issues.
    #[error("rich-text-doc: version conflict on document: {0}")]
    Conflict(String),

    /// The `apply_patch` payload violated the provider's
    /// patch-encoding contract — malformed bytes, unsupported
    /// version, unrecognized shape. The payload string carries the
    /// provider's diagnostic.
    #[error("rich-text-doc: invalid patch: {0}")]
    InvalidPatch(String),

    /// The `title` on `create_document` violated the title format
    /// contract — empty string, exceeds 256-byte UTF-8 limit, etc.
    /// The exact rule that fired lives in the payload string.
    #[error("rich-text-doc: invalid title: {0}")]
    InvalidTitle(String),

    /// Anything the backend refused that doesn't fit the more
    /// specific variants — driver-level I/O failure, serialization
    /// error, lock-contention timeout. The payload string carries
    /// the backend's diagnostic; callers surface it or log it.
    #[error("rich-text-doc: internal error: {0}")]
    Internal(String),
}

/// Convenience alias so `Result<T, DocError>` reads as
/// `rich_text_doc::Result<T>` in call sites (mirrors
/// `std::io::Result`).
pub type Result<T> = std::result::Result<T, DocError>;
