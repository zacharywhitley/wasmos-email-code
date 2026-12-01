//! Many-to-many mailbox membership.
//!
//! A single canonical message may belong to multiple mailboxes
//! simultaneously — this is the Gmail label semantics, and even on
//! IMAP where a message usually appears in one folder, some servers
//! expose the same UID through multiple mailboxes. The canonical
//! model treats membership as a relation ([EMAIL-ADR-004]), never as
//! a "folder" field on the message.
//!
//! "Move" is therefore not a primitive — it's a sequenced pair
//! `remove_from(old) + add_to(new)`, which lets providers like Gmail
//! represent it faithfully as a label change.

use crate::id::{MailboxId, MessageId};
use crate::timestamp::Timestamp;

/// One tuple of the message × mailbox relation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MailboxMembership {
    /// The message that is a member.
    pub message: MessageId,

    /// The mailbox it is a member of.
    pub mailbox: MailboxId,

    /// When this membership was committed locally. Updated on
    /// confirmed remote changes, not on sync-poll-only observations.
    pub observed_at: Timestamp,
}
