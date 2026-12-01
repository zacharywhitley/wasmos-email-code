//! Durable event envelope and payload types.
//!
//! Mirrors the future `email_events` SQLite table one-to-one:
//! `(seq INTEGER PK, account_id, lease_generation, payload_kind,
//! payload_json, created_at, ack_at NULLABLE)`.

use wasmos_email_types::{AccountId, DraftId, MailboxId, MessageId, SubmissionId};

/// Monotonically increasing lease generation stamped on every
/// publish. The sync layer increments on a successful lease
/// takeover; a stale generation at commit is rejected with
/// [`LeaseGeneration`] fencing (SYNC-I6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LeaseGeneration(pub u64);

impl LeaseGeneration {
    /// Starting generation for a fresh account. Callers hand this
    /// out at bootstrap and increment on each lease acquisition.
    pub const INITIAL: LeaseGeneration = LeaseGeneration(0);

    /// Return the next generation above this one.
    pub fn next(self) -> LeaseGeneration {
        LeaseGeneration(self.0.saturating_add(1))
    }
}

/// Primary-key sequence within an account's outbox. Monotonically
/// increasing by publish order; publishers use this as a cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EventSeq(pub u64);

/// Opaque, globally-unique event id. Formed from `(account, seq)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EventId {
    /// Owning account.
    pub account: AccountId,
    /// Publish sequence inside that account's outbox.
    pub seq: EventSeq,
}

/// Payload variants this crate publishes. Richer variants land in
/// E4 and E6.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventPayload {
    /// A new message landed in the local store.
    MessageIngested {
        /// Message id.
        id: MessageId,
        /// Mailbox it landed in.
        mailbox: MailboxId,
    },
    /// A message moved from one mailbox to another.
    MessageMoved {
        /// Message id.
        id: MessageId,
        /// Mailbox it moved from.
        from: MailboxId,
        /// Mailbox it moved to.
        to: MailboxId,
    },
    /// Flags changed on a message.
    FlagChanged {
        /// Message id.
        id: MessageId,
    },
    /// A message was permanently deleted.
    Deleted {
        /// Deleted message id.
        id: MessageId,
    },
    /// A draft was saved.
    DraftSaved {
        /// Draft id.
        id: DraftId,
    },
    /// A submission transitioned state.
    SubmissionStateChanged {
        /// Submission id.
        id: SubmissionId,
    },
}

/// One row in the outbox. Carries publish-time metadata so a
/// restarted subscriber can resume at the right sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// Globally-unique event id.
    pub id: EventId,
    /// Lease generation of the writer that published this event.
    pub lease_generation: LeaseGeneration,
    /// The payload.
    pub payload: EventPayload,
}

/// An acknowledgement a subscriber submits after processing one
/// event. The outbox marks the row acked and will not redeliver it
/// to that subscriber.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ack {
    /// Event id being acknowledged.
    pub event: EventId,
    /// Subscriber whose cursor to advance.
    pub subscriber: String,
}
