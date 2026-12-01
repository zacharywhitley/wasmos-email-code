//! Draft message record.
//!
//! A draft is a client-authored message in progress. Drafts and
//! received messages share the same [`crate::MessageId`] space only
//! when the draft has been **confirmed** on the provider's Drafts
//! mailbox (directive §7.9) — until then the draft is referenced
//! only by its [`crate::DraftId`].
//!
//! Headers that affect wire-level routing (`From:`, `To:`, `Cc:`,
//! `Bcc:`, `Reply-To:`) are carried as structured
//! [`crate::AddressList`]s rather than raw strings so the submission
//! pipeline (`wasmos-email-submission`) can validate them before
//! handing them to the MIME builder. Preventing CRLF / header-
//! injection in those fields is the builder's responsibility
//! (SEC-11); the shape here is the contract.

use crate::address::AddressList;
use crate::id::{AccountId, AttachmentId, DraftId, MessageId};
use crate::message::ContentBlobRef;
use crate::timestamp::Timestamp;

/// Where a draft is in the compose → submit → confirmed lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum DraftState {
    /// Being edited. Not yet handed to submission.
    Editing,
    /// Handed to the submission pipeline; a
    /// [`crate::SubmissionId`] exists and is making progress.
    /// The draft stays referenceable while in flight so the author
    /// can cancel (directive §7.11).
    Submitting,
    /// Submission accepted; the resulting canonical message id is
    /// recorded in [`Draft::confirmed_message`]. The draft is
    /// typically kept for audit for a bounded window (directive
    /// §9.7).
    Submitted,
    /// Submission failed terminally. See the paired [`crate::Submission`]
    /// for the last error; the draft itself can be edited and
    /// re-submitted.
    Failed,
}

/// Body content for a draft. Either half may be `None`; a draft with
/// both set produces a `multipart/alternative` on the wire, with
/// `text/plain` first per RFC 2046 §5.1.4.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DraftBody {
    /// `text/plain; charset=utf-8`. Stored as a Unicode string so
    /// the builder can quote-safe it without a decoding step.
    pub plain: Option<String>,
    /// `text/html; charset=utf-8`. UNTRUSTED when the draft is
    /// imported — the HTML sanitizer hook (ADR-013) runs before
    /// rendering back to any UI, not here.
    pub html: Option<String>,
}

/// A client-authored message in progress.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Draft {
    /// Local primary key.
    pub id: DraftId,

    /// Account the draft composes against. The submitting account
    /// MAY differ from the account the draft replies within; sending
    /// policy handles the mismatch at submit time.
    pub account: AccountId,

    /// Set on a reply / forward: the message the draft is composed
    /// in response to. Threading uses this to pre-populate the
    /// `References:` / `In-Reply-To:` headers.
    pub in_reply_to: Option<MessageId>,

    /// Set on an edit of an already-delivered draft: the canonical
    /// message id of the previously-submitted draft (e.g., Gmail's
    /// "draft of reply" workflow where the Drafts folder entry is
    /// itself a canonical message).
    pub confirmed_message: Option<MessageId>,

    /// Subject line as the author typed it. May be empty.
    pub subject: String,

    /// Sender identity (one address; drafts don't model Sender /
    /// envelope-from separately yet — the submission pipeline sets
    /// `Sender:` when the account's identity differs from `from`).
    pub from: AddressList,

    pub reply_to: AddressList,
    pub to: AddressList,
    pub cc: AddressList,
    pub bcc: AddressList,

    /// Body text.
    pub body: DraftBody,

    /// Attachments. The draft holds references — the blob bytes live
    /// in the staged-blob store until the submission commits them.
    pub attachments: Vec<DraftAttachment>,

    /// Current state.
    pub state: DraftState,

    /// When the draft was first created locally.
    pub created_at: Timestamp,

    /// When the draft was last edited or state-transitioned.
    pub updated_at: Timestamp,
}

/// Attachment reference attached to a draft. Distinct from
/// [`crate::Attachment`] because draft attachments live in staged
/// storage and aren't tied to a confirmed content version yet.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DraftAttachment {
    /// Local id, stable within the draft. Reused as the
    /// [`crate::AttachmentId`] when the draft submits successfully.
    pub id: AttachmentId,

    /// Reference to the staged blob (see [`crate::ContentBlobRef`];
    /// the staged-blob store exposes the same digest shape).
    pub blob: ContentBlobRef,

    /// Filename as supplied by the author, before any sanitization.
    pub filename: Option<String>,

    /// Inline content-id, when the author wants the attachment to
    /// render inline in the HTML body.
    pub content_id: Option<String>,
}
