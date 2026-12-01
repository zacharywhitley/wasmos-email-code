//! Conversation / thread record.
//!
//! Threading is derived locally from the RFC 5322 `References:` +
//! `In-Reply-To:` header chain, with subject normalization (strip
//! `Re:` / `Fwd:` / RFC 5064 `List-Reply`-style prefixes, collapse
//! whitespace) as a tie-breaker when the header chain is missing.
//! Provider-supplied thread ids (Gmail `threadId`, Graph
//! `conversationId`) are **hints** — they adjust the derivation,
//! never override the canonical identity. See ADR-010 (local-first
//! derivations).
//!
//! Thread membership is a **derived** relation: no row of
//! [`crate::EmailMessage`] carries a `thread` field. The relation
//! lives in the store as a separate association, keyed by
//! [`ThreadId`] × [`crate::MessageId`]; the typed record here is the
//! summary that the thread listing / search surface returns.

use crate::address::AddressList;
use crate::id::{MessageId, ThreadId};
use crate::timestamp::Timestamp;

/// Canonical thread summary. One row per thread.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Thread {
    /// Local primary key.
    pub id: ThreadId,

    /// The earliest message in the thread's header-chain order.
    /// When the chain is broken or missing, this is the earliest
    /// `received_at` the thread knows about.
    pub root_message: MessageId,

    /// Subject line of the thread's root message, with the
    /// reply/forward prefix stripped per the normalization rule
    /// above. Preserved verbatim case; empty string when the root
    /// had no `Subject:` header.
    pub normalized_subject: String,

    /// Deduplicated list of participants observed across the thread's
    /// `From:` and `Reply-To:` headers, in first-seen order. Not a
    /// recipient list — see the individual messages for `To:` / `Cc:`.
    pub participants: AddressList,

    /// Wall-clock time of the latest message in the thread (whichever
    /// of header `Date:` / `received_at` the sort order uses — the
    /// store chooses one and keeps it stable across a sort window).
    pub latest_at: Timestamp,

    /// Count of messages currently associated with this thread. The
    /// field is a cache of the count query — a thread's membership
    /// is the authoritative relation.
    pub message_count: u32,

    /// `true` when at least one message in the thread has unread
    /// state. Cached at write time; re-derived on state update.
    pub has_unread: bool,
}
