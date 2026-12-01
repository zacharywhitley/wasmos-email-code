//! Mutable message flags and the aggregated state record.
//!
//! Kept separate from the content and identity layers so a field-level
//! update to `unread` does not collide with an unrelated content or
//! membership change ([EMAIL-ADR-004], directive §11.3).

use crate::id::MessageId;
use crate::timestamp::Timestamp;

/// Individual mutable flag. The system flags match IMAP's
/// \Seen / \Answered / \Flagged / \Draft / \Deleted plus a
/// free-form string for provider-defined keywords.
///
/// `\Deleted` is intentionally omitted here because it is modelled
/// separately by the `deletion` interface (recoverable deletion
/// first, purge independently per EMAIL-ADR-007).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum MessageFlag {
    /// Message has been read by a client authorized to mark state.
    Seen,
    /// A reply has been composed and submitted.
    Answered,
    /// Flagged / starred.
    Flagged,
    /// Draft status (local or synchronized).
    Draft,
    /// Provider keyword (`$Important`, `JunkRecorded`, …) preserved
    /// verbatim. Normalized to lowercase for case-insensitive
    /// comparison would be wrong here — IMAP keywords are
    /// case-sensitive per RFC 3501 §2.3.2.
    Keyword(String),
}

/// Aggregate mutable state for one message.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MessageState {
    /// Which message this state belongs to.
    pub message: Option<MessageId>,

    /// Currently-set flags.
    pub flags: Vec<MessageFlag>,

    /// When the state was last committed locally (not when the
    /// remote server last modified it).
    pub updated_at: Option<Timestamp>,
}

impl MessageState {
    /// `true` if `\Seen` is present.
    pub fn is_read(&self) -> bool {
        self.flags.iter().any(|f| matches!(f, MessageFlag::Seen))
    }

    /// `true` if `\Flagged` is present.
    pub fn is_flagged(&self) -> bool {
        self.flags.iter().any(|f| matches!(f, MessageFlag::Flagged))
    }
}
