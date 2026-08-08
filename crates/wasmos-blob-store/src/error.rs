//! Error types mirroring the WIT `blob-store-error` variants.
//!
//! Every variant here is a proper 1:1 mirror of the shapes in
//! `wit/deps/wasmos-blob-store/blob-store.wit`. When the eventual
//! wasm-hosted provider lands, the host shim between this crate
//! and the WIT boundary is a mechanical field mapping; any
//! divergence here breaks that. Keep it 1:1.
//!
//! Naming: WIT kebab-case → Rust CamelCase for variant names; WIT
//! variant payloads become tuple / named-struct variants in the
//! Rust enum. `key` (the WIT `type key = string`) surfaces as
//! `String` on the Rust side — WIT type aliases collapse to their
//! underlying representation in idiomatic Rust.

use thiserror::Error;

/// Why a `put` / `put-strict` / `get` / `head` / `delete` / `list`
/// call failed. Mirrors `wasmos:blob-store/blob-store#blob-store-error`.
///
/// Distinct from a successful `list` that returns zero matches —
/// an error means the call never reached its intended effect.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum BlobStoreError {
    /// The requested key does not exist. Surfaced by `get`, `head`,
    /// and `delete`. `put` never surfaces this (it creates on
    /// absence); `put-strict` surfaces `KeyConflict` instead when
    /// the key IS present, and succeeds on absence.
    #[error("blob-store: key not found: {0}")]
    NotFound(String),

    /// A `put-strict` refused because the key already exists. Only
    /// surfaced by `put_strict`.
    #[error("blob-store: key already exists: {0}")]
    KeyConflict(String),

    /// Backend cannot store more bytes — the in-memory reference
    /// hits its configured `with_max_blob_size` limit. Payload
    /// string carries the driver's diagnostic (which limit, what
    /// magnitude).
    #[error("blob-store: storage full: {0}")]
    StorageFull(String),

    /// A wrapping provider (D-016 / D-017 policy layer) refused
    /// the call for the given key. The reference impl does NOT
    /// itself emit this — a wrapping policy provider does.
    #[error("blob-store: permission denied for key: {0}")]
    PermissionDenied(String),

    /// The key violates the format contract — empty string, UTF-8
    /// length >1024 bytes, contains a NUL byte, etc. The exact
    /// rule that fired lives in the payload string so callers can
    /// surface a legible message.
    #[error("blob-store: invalid key: {0}")]
    InvalidKey(String),

    /// Anything the backend refused that doesn't fit the more
    /// specific variants — a driver-level I/O error, a lock
    /// contention timeout. The payload string carries the
    /// backend's diagnostic; callers surface it or log it.
    #[error("blob-store: internal error: {0}")]
    Internal(String),
}

/// Convenience alias so `Result<T, BlobStoreError>` reads as
/// `blob_store::Result<T>` in call sites (mirrors
/// `std::io::Result`).
pub type Result<T> = std::result::Result<T, BlobStoreError>;
