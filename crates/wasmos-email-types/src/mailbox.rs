//! Mailbox / label / folder metadata.
//!
//! The canonical model accommodates every provider's mailbox
//! semantics (directive §6.4):
//!
//! - Hierarchical IMAP folders.
//! - Flat Gmail labels (with multi-membership per message —
//!   [`crate::MailboxMembership`]).
//! - Microsoft Graph folders with immutable ids.
//! - Special-use roles across all of the above via [`MailboxRole`].
//! - Virtual / locally-derived mailboxes.

use crate::id::MailboxId;

/// RFC 6154-style special-use role for a mailbox. Kept narrower than
/// RFC 6154 at this version (`MailLists`, `Templates` etc. are not
/// expressed yet); extensions land through a future
/// `MailboxRole::Other(String)` variant when a real consumer needs
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum MailboxRole {
    Inbox,
    Sent,
    Drafts,
    Trash,
    Junk,
    Archive,
    /// Gmail-style "All Mail" / "every message that isn't trashed".
    AllMail,
}

/// Canonical mailbox record. One row per mailbox per account.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Mailbox {
    /// Local id.
    pub id: MailboxId,

    /// Display name as reported by the provider (or user-chosen for
    /// local accounts). Preserved case and whitespace.
    pub display_name: String,

    /// Provider-native path / id, if distinct from `display_name`.
    /// IMAP: UTF-7-decoded hierarchical path. Gmail: the label id.
    /// Microsoft Graph: the folder id (preferring the immutable form
    /// when exposed). JMAP: the mailbox id. Local: unset.
    pub provider_path: Option<String>,

    /// Parent mailbox (hierarchical IMAP and Graph only). `None` for
    /// top-level mailboxes and for flat-label providers.
    pub parent: Option<MailboxId>,

    /// Special-use role, if any.
    pub role: Option<MailboxRole>,

    /// `true` for a locally derived virtual mailbox (e.g., "Important
    /// unread" filter). Virtual mailboxes don't participate in
    /// remote sync writes.
    pub virtual_mailbox: bool,
}
