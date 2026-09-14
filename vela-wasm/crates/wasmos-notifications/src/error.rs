//! Error types mirroring the WIT `notification-error` variants.
//!
//! Every variant here is a proper 1:1 mirror of the shapes in
//! `wit/deps/wasmos-notifications/notifications.wit`. When the
//! eventual wasm-hosted provider lands, the host shim between this
//! crate and the WIT boundary is a mechanical field mapping; any
//! divergence here breaks that. Keep it 1:1.
//!
//! Naming: WIT kebab-case → Rust CamelCase for variant names; WIT
//! variant payloads become tuple variants in the Rust enum.

use thiserror::Error;

/// Why a `post` / `mark-read` / `mark-all-read` /
/// `list-notifications` / `subscription.next` call failed. Mirrors
/// `wasmos:notifications/notifications#notification-error`.
///
/// Distinct from a successful `list-notifications` that returns zero
/// rows — an error means the call never reached its intended effect.
///
/// `delete-notification` NEVER surfaces an error variant on missing
/// id — see the module doc in `lib.rs` on the "delete is idempotent"
/// convention that diverges from `wasmos:blob-store` on purpose.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum NotificationError {
    /// The requested notification id does not exist. Surfaced by
    /// `mark_read` and `subscription.next` (on a subscription whose
    /// provider dropped mid-flight). `delete_notification` does NOT
    /// surface this — deleting a missing id is a no-op success.
    #[error("notifications: id not found: {0}")]
    NotFound(String),

    /// A wrapping provider (D-016 / D-017 policy layer) refused the
    /// call. The reference impl does NOT itself emit this — a
    /// wrapping policy provider does.
    #[error("notifications: permission denied for id: {0}")]
    PermissionDenied(String),

    /// The `post` payload violated the shape contract — empty title,
    /// oversize title, oversize body, empty source. The payload
    /// string carries the specific rule that fired so callers can
    /// surface a legible message.
    #[error("notifications: invalid post: {0}")]
    InvalidPost(String),

    /// Anything the backend refused that doesn't fit the more
    /// specific variants — driver-level I/O failure, lock-contention
    /// timeout, subscription lagged past its broadcast capacity. The
    /// payload string carries the backend's diagnostic; callers
    /// surface it or log it.
    #[error("notifications: internal error: {0}")]
    Internal(String),
}

/// Convenience alias so `Result<T, NotificationError>` reads as
/// `notifications::Result<T>` in call sites (mirrors `std::io::Result`
/// + the sibling crates' `Result` aliases).
pub type Result<T> = std::result::Result<T, NotificationError>;
