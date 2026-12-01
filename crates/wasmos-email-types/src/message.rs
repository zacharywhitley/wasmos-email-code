//! The canonical message representation.
//!
//! Three distinct records, together describing one message:
//!
//! 1. [`EmailMessage`] — identity + the always-available summary
//!    fields (subject line, address participants, timestamps).
//! 2. [`ProviderIdentity`] — the per-account mapping into a
//!    provider's own id space. One `EmailMessage` may have multiple
//!    `ProviderIdentity` rows (same message synced from two accounts).
//! 3. [`MessageContent`] — a content version, referencing blobs for
//!    the raw bytes and decoded alternatives.
//!
//! Field-level mutations against [`crate::MessageState`] and
//! [`crate::MailboxMembership`] do **not** rewrite any of these
//! records.

use crate::address::AddressList;
use crate::id::{AccountId, ContentDigest, MailboxId, MessageId, ProviderMessageId, RfcMessageId};
use crate::timestamp::Timestamp;

/// The canonical message identity + summary data.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EmailMessage {
    /// Local primary key — the canonical identity (directive §6.3).
    pub id: MessageId,

    /// The account this message's canonical representation lives in.
    /// A separate `EmailMessage` would exist if the same message
    /// were synchronized under a different account.
    pub account: AccountId,

    /// The RFC 5322 `Message-ID:` header, if present. Kept as search
    /// / threading evidence; **never** used as a primary key.
    pub rfc_message_id: Option<RfcMessageId>,

    /// Subject line as-parsed. Preserves the raw text; decoded
    /// RFC 2047 encoded-words become proper Unicode here.
    pub subject: Option<String>,

    /// Senders (From: header). RFC 5322 allows multiple, though
    /// most messages have exactly one.
    pub from: AddressList,

    /// Reply-To addresses.
    pub reply_to: AddressList,

    /// Recipients.
    pub to: AddressList,
    pub cc: AddressList,
    /// Bcc recipients — present only in locally composed drafts and
    /// outgoing submissions; incoming messages do not carry Bcc.
    pub bcc: AddressList,

    /// Header `Date:` field, parsed. Note: the `received_at` in a
    /// summary is typically the provider's reception time, which is
    /// more reliable for sorting.
    pub header_date: Option<Timestamp>,

    /// When the message first appeared at the provider (and, for the
    /// local provider, when it was ingested).
    pub received_at: Option<Timestamp>,

    /// When this canonical identity row was committed locally.
    pub ingested_at: Timestamp,
}

/// Mapping from the canonical identity to a provider's own id space.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ProviderIdentity {
    pub local: MessageId,
    pub provider_message_id: ProviderMessageId,

    /// For IMAP: `(account, mailbox, uidvalidity, uid)` is the
    /// stable identity (directive §9.2). UIDVALIDITY is modeled
    /// here as part of the provider id string; a downstream
    /// provider-aware query can split it.
    ///
    /// For Gmail / Graph: a single provider message id spans every
    /// label / folder; `mailbox_hint` stays `None`.
    pub mailbox_hint: Option<MailboxId>,
}

/// Reference to a durable content blob. The actual bytes are stored
/// out-of-band (object store / ZeroFS, see `wasmos-email-store`);
/// metadata rows carry only this reference.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ContentBlobRef {
    /// Content-addressed digest of the referenced bytes. Also the
    /// filename of the durable blob.
    pub digest: ContentDigest,

    /// Byte length of the blob.
    pub length: u64,

    /// Suggested media type (`Content-Type:`, including parameters)
    /// when known. Not used for authorization decisions.
    pub media_type: Option<String>,
}

/// Local materialization state for one message's content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum ContentState {
    Unavailable,
    MetadataOnly,
    PartiallyMaterialized,
    Materialized,
}

/// One content version for a message. Several `MessageContent` rows
/// may exist per [`EmailMessage`] when a provider re-renders.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MessageContent {
    pub message: MessageId,

    /// Monotonically increasing version per message.
    pub version: u64,

    /// Raw RFC 5322 bytes when the provider exposed them (directive
    /// EMAIL-ADR-013: never reconstruct and present as original).
    pub raw: Option<ContentBlobRef>,

    /// Decoded plain-text alternative, when present.
    pub plain_text: Option<ContentBlobRef>,

    /// Decoded HTML alternative, when present. UNTRUSTED input —
    /// see EMAIL-ADR-013 and directive §13.5.
    pub html: Option<ContentBlobRef>,

    /// Local materialization status at `recorded_at`.
    pub state: ContentState,

    /// When this content version was committed locally.
    pub recorded_at: Timestamp,
}
