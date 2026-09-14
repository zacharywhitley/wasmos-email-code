//! Rust mirrors of the WIT `notification` / `post-request` /
//! `list-options` / `severity` records + enum.
//!
//! Every field name is a direct WIT kebab-case → Rust snake_case
//! translation; a wasm-hosted provider's host shim between this
//! crate and the WIT boundary is a mechanical field mapping. Keep
//! it 1:1.

/// Severity level for a notification. Mirrors the WIT `enum severity`.
/// Ordering is ascending in urgency — `Info` is least urgent, `Error`
/// the most. Consumers that filter by minimum severity may compare
/// discriminants directly (`if s as u8 >= Severity::Warning as u8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Severity {
    /// Informational — a status update, a heads-up. Default severity
    /// for a producer that hasn't picked one.
    Info = 0,
    /// Success — a workflow completed, a write acknowledged. Distinct
    /// from `Info` because UIs typically colour it differently.
    Success = 1,
    /// Warning — a non-fatal condition worth surfacing. Not an error;
    /// the operation succeeded but something is off.
    Warning = 2,
    /// Error — a failure the recipient should act on. WIT-side escapes
    /// as `%error` because `error` is a reserved keyword in the WIT
    /// lexer; Rust has no such collision.
    Error = 3,
}

impl Severity {
    /// Every severity level, in ascending-urgency order. Handy for
    /// exhaustive tests + UI-side severity pickers.
    #[must_use]
    pub const fn all() -> [Self; 4] {
        [Self::Info, Self::Success, Self::Warning, Self::Error]
    }

    /// The WIT-shape string for this severity. Matches the enum tag
    /// name the wire uses. `Error` returns `"error"` (not `"%error"`
    /// — the `%` escape lives only in WIT source).
    #[must_use]
    pub const fn as_wit_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Success => "success",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

/// One notification record. Mirrors `wasmos:notifications/notifications#notification`.
/// Returned by `post`, `list_notifications`, and `Subscription::next`;
/// wire shape identical across all three.
///
/// `read: bool` reflects the per-record read state — a
/// `target_principal: None` (broadcast) notification marked read by
/// one recipient is also read by every other, per the v0.1 semantics
/// documented in the WIT module doc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    /// Provider-minted id, opaque to the caller. The in-memory
    /// reference uses UUID v4; wrapping providers may substitute a
    /// different id shape.
    pub id: String,
    /// See [`Severity`] for the four levels.
    pub severity: Severity,
    /// One-line headline. Non-empty; ≤256 bytes UTF-8 (validated at
    /// `post` time).
    pub title: String,
    /// Optional longer body. ≤4096 bytes UTF-8 if present.
    pub body: Option<String>,
    /// Producer-chosen source tag. See the WIT `notification.source`
    /// docstring.
    pub source: String,
    /// `Some(principal)` = directed at that principal. `None` =
    /// broadcast to every subscriber.
    pub target_principal: Option<String>,
    /// Optional deep-link a UI can wire to a "View" button.
    pub action_url: Option<String>,
    /// Epoch-millis at which the notification was posted.
    pub created_at_ms: u64,
    /// Read state. `false` at post time; `true` after any `mark_read`
    /// / `mark_all_read` touching this id.
    pub read: bool,
}

/// Payload for `post`. Mirrors `wasmos:notifications/notifications#post-request`
/// — the same fields as [`Notification`] without the provider-minted
/// `id` / `created_at_ms` / `read`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostRequest {
    /// See [`Severity`]. A caller that hasn't picked one SHOULD
    /// default to `Severity::Info`.
    pub severity: Severity,
    /// Non-empty; ≤256 bytes UTF-8. Validation surfaces as
    /// [`crate::error::NotificationError::InvalidPost`] at post time.
    pub title: String,
    /// Optional; ≤4096 bytes UTF-8 if present.
    pub body: Option<String>,
    /// Producer-chosen source tag.
    pub source: String,
    /// `Some(principal)` = directed at that principal. `None` =
    /// broadcast.
    pub target_principal: Option<String>,
    /// Optional deep-link.
    pub action_url: Option<String>,
}

/// Options for [`crate::Notifications::list_notifications`]. Mirrors
/// `wasmos:notifications/notifications#list-options`. Every field
/// bounds the result; combining fields narrows further (AND
/// composition, not OR).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ListOptions {
    /// When `true`, only notifications with `read == false` are
    /// returned. When `false`, both read and unread are returned.
    pub only_unread: bool,
    /// Cap on the row count. `Some(n)` caps at `n`; `None` uses the
    /// server default (100 in the reference, hard cap 1000).
    pub limit: Option<u32>,
    /// Only notifications with `created_at_ms >= since_ms` are
    /// returned. `None` = no lower bound.
    pub since_ms: Option<u64>,
}

impl ListOptions {
    /// Convenience — the all-defaults options record ("everything for
    /// the principal + broadcasts, up to the server default limit").
    #[must_use]
    pub const fn all() -> Self {
        Self {
            only_unread: false,
            limit: None,
            since_ms: None,
        }
    }

    /// Builder-style `only_unread` toggle.
    #[must_use]
    pub const fn only_unread(mut self, only_unread: bool) -> Self {
        self.only_unread = only_unread;
        self
    }

    /// Builder-style `limit` setter.
    #[must_use]
    pub const fn with_limit(mut self, limit: u32) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Builder-style `since_ms` setter.
    #[must_use]
    pub const fn since(mut self, since_ms: u64) -> Self {
        self.since_ms = Some(since_ms);
        self
    }
}
