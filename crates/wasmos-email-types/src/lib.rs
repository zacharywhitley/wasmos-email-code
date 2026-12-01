//! # Canonical email domain types
//!
//! Provider-independent types that every other `wasmos-email-*` crate
//! builds on. No wasmtime, no WIT-generated types, no provider
//! protocol semantics appear here — this is the pure-Rust foundation
//! guaranteed by [EMAIL-ADR-003] and [EMAIL-ADR-004].
//!
//! ## Identities ([EMAIL-ADR-004])
//!
//! The canonical model distinguishes **four** orthogonal identities
//! for one email, recorded on separate types so the type system
//! prevents accidentally using one where another is expected:
//!
//! | Identity          | Type              | Scope                      |
//! |-------------------|-------------------|----------------------------|
//! | Local message id  | [`MessageId`]     | Stable within this WasmOS  |
//! | Provider id       | [`ProviderMessageId`] | Account + provider     |
//! | RFC Message-ID    | [`RfcMessageId`]  | Internet-wide, non-unique  |
//! | Content digest    | [`ContentDigest`] | Content bytes (blake3)     |
//!
//! None is the primary key of the other — in particular, the RFC
//! `Message-ID:` header **MUST NOT** be used as a primary key
//! (directive §6.3).
//!
//! ## Four-way separation ([EMAIL-ADR-004])
//!
//! Content, identity, membership, and mutable state live in distinct
//! structures so field-level updates do not clobber unrelated
//! concurrent changes:
//!
//! - **Content**: [`MessageContent`] + [`ContentBlobRef`] +
//!   [`MimeStructure`] — immutable or versioned.
//! - **Identity**: [`EmailMessage`] + [`ProviderIdentity`] —
//!   append-only mapping.
//! - **Membership**: [`MailboxMembership`] — many-to-many,
//!   provider-aware (a Gmail message may belong to multiple labels).
//! - **State**: [`MessageState`] + [`MessageFlag`] — mutable.
//!
//! ## Not here
//!
//! - Parsed MIME. See `wasmos-email-mime` for the framing layer over
//!   `mail-parser`.
//! - Persistence. See `wasmos-email-store` for the SQLite + blob
//!   layer.
//! - Synchronization state (`SyncCheckpoint`, `ChangeBatch`, lease,
//!   mutation journal). See `wasmos-email-sync`.
//!
//! [EMAIL-ADR-003]: `wasmos-email` audit directory
//! [EMAIL-ADR-004]: `wasmos-email` audit directory

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![warn(rust_2018_idioms)]

pub mod address;
pub mod attachment;
pub mod draft;
pub mod error;
pub mod flag;
pub mod id;
pub mod mailbox;
pub mod membership;
pub mod message;
pub mod submission;
pub mod thread;
pub mod timestamp;

pub use address::{Address, AddressList, AddressParseError, EmailAddress};
pub use attachment::{Attachment, AttachmentDisposition};
pub use draft::{Draft, DraftAttachment, DraftBody, DraftState};
pub use error::{EmailError, ErrorCode};
pub use flag::{MessageFlag, MessageState};
pub use id::{
    AccountId, AttachmentId, ContentDigest, DraftId, MailboxId, MessageId, ProviderMessageId,
    RfcMessageId, SubmissionId, ThreadId,
};
pub use mailbox::{Mailbox, MailboxRole};
pub use membership::MailboxMembership;
pub use message::{ContentBlobRef, ContentState, EmailMessage, MessageContent, ProviderIdentity};
pub use submission::{Submission, SubmissionState};
pub use thread::Thread;
pub use timestamp::Timestamp;

/// WIT package version this crate's types target. Keep in lockstep
/// with `wit/deps/wasmos-email/types.wit`'s `package` line.
pub const WIT_PACKAGE_VERSION: &str = "wasmos:email@0.1.0";

/// Provider kind, matching the WIT `types.provider-kind` enum. The
/// WIT-generated version lives in the host runtime crate; this one
/// is the pure-Rust domain representation that storage and sync
/// speak.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum ProviderKind {
    /// IMAP, with a separate SMTP submission connection where sending
    /// is enabled.
    Imap,
    /// JMAP over HTTPS.
    Jmap,
    /// Gmail API.
    Gmail,
    /// Microsoft Graph mail.
    MicrosoftGraph,
    /// POP3, deferred per directive §9.7 — emits a capability-descriptor
    /// marking most operations `unsupported`.
    Pop3,
    /// No remote provider; local-only account (directive §21).
    Local,
    /// Loaded through the adapter extension mechanism (directive §8.5).
    Extension,
}

impl ProviderKind {
    /// `true` when the provider has a live remote connection concept
    /// (anything other than `Local`).
    pub fn is_remote(self) -> bool {
        !matches!(self, ProviderKind::Local)
    }
}
