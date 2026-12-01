//! Attachment record.
//!
//! An attachment is a named reference to a [`crate::ContentBlobRef`]
//! within the scope of one [`crate::MessageContent`] version. Keeping
//! the blob reference out-of-band from the attachment metadata means
//! a client can inspect an attachment's filename, size, and media
//! type without materializing its bytes (directive §9.4 lazy
//! content fetch).
//!
//! Attachment identity is scoped to a content version — the same
//! file re-attached to a reply is a new [`Attachment`] with a new
//! [`AttachmentId`], even when its [`crate::ContentDigest`] matches.
//! Content-addressed deduplication is a storage concern, not an
//! identity concern (ADR-004).

use crate::id::{AttachmentId, MessageId};
use crate::message::ContentBlobRef;

/// How the attachment is meant to render in the message body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum AttachmentDisposition {
    /// Rendered inline in the message body (referenced by a MIME
    /// `cid:` URL from the HTML alternative). Carries a non-`None`
    /// [`Attachment::content_id`].
    Inline,
    /// Presented as a downloadable file alongside the body. The
    /// default for most mail-client UIs.
    Attached,
}

/// One attachment on one content version.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Attachment {
    /// Local primary key, scoped to the containing content version.
    pub id: AttachmentId,

    /// The message whose content version holds this attachment.
    pub message: MessageId,

    /// Monotonic version of the [`crate::MessageContent`] this
    /// attachment belongs to.
    pub content_version: u64,

    /// Durable storage reference. The byte length and media type
    /// propagate from the MIME part; the digest is content-addressed.
    pub blob: ContentBlobRef,

    /// `Content-Disposition` filename or (when that header was
    /// missing) `Content-Type` `name=` parameter. Decoded from
    /// RFC 2047 encoded-words and RFC 2231 continuations.
    pub filename: Option<String>,

    /// The MIME `Content-ID:` header value (angle brackets
    /// stripped), used to resolve `cid:` references from the HTML
    /// alternative. Present iff the part was inline-referenced.
    pub content_id: Option<String>,

    /// Disposition classification as declared by the MIME part
    /// (`Content-Disposition: attachment` → `Attached`; `inline` +
    /// `Content-ID` match → `Inline`; otherwise default to `Attached`).
    pub disposition: AttachmentDisposition,
}
