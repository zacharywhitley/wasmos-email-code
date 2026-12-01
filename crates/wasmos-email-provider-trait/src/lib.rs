//! # Provider contract (E4)
//!
//! The contract every provider adapter implements. The canonical
//! engine in `wasmos-email-provider-shared` calls through this
//! trait regardless of whether the provider is local, IMAP, Gmail,
//! or JMAP — satisfying A-04 and ADR-003.

#![forbid(unsafe_code)]
#![warn(rust_2018_idioms)]

use async_trait::async_trait;

use wasmos_email_types::{AccountId, EmailError, MailboxId, MessageId, ProviderMessageId, RfcMessageId};

/// Provider-level error. Wraps `EmailError` with a few provider-
/// specific extras that the shared engine inspects.
#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    /// Backing `EmailError`.
    #[error("{0}")]
    Email(#[from] EmailError),
    /// Provider says the cursor is older than any history it still
    /// has. The engine responds with a full resync.
    #[error("cursor stale")]
    StaleCursor,
    /// Provider says UID validity changed; the engine resets.
    #[error("uid validity changed")]
    UidValidityChanged,
}

/// Opaque per-provider sync cursor. The engine persists it and
/// hands it back on the next [`Provider::fetch_window`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncCursor {
    /// Provider-opaque bytes.
    pub token: Vec<u8>,
}

/// One mailbox descriptor returned by `discover_mailboxes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredMailbox {
    /// Local-stable id (the provider stays authoritative).
    pub id: MailboxId,
    /// User-visible name.
    pub name: String,
    /// Role hint: `inbox`, `sent`, `drafts`, `trash`, `archive`, …
    pub role: String,
}

/// One message metadata record produced by a fetch pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedMessage {
    /// Local message id.
    pub id: MessageId,
    /// Provider's own id (e.g. IMAP UID, Gmail message id).
    pub provider_id: ProviderMessageId,
    /// RFC 5322 Message-ID: header value, if present.
    pub rfc_message_id: Option<RfcMessageId>,
    /// Subject (if present).
    pub subject: Option<String>,
    /// Received at (unix millisecond epoch).
    pub received_at_ms: i64,
    /// Full MIME size.
    pub size_bytes: u64,
    /// Which mailbox this fetch landed it in.
    pub mailbox: MailboxId,
}

/// One change event from the provider's side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderChange {
    /// A new message is available.
    MessageAdded {
        /// Added message id.
        id: MessageId,
    },
    /// A message's flags changed.
    FlagChanged {
        /// Message id.
        id: MessageId,
    },
    /// A message was moved.
    Moved {
        /// Message id.
        id: MessageId,
        /// New mailbox.
        to: MailboxId,
    },
    /// A message was deleted.
    Deleted {
        /// Message id.
        id: MessageId,
    },
}

/// One mutation the engine wants to replay to the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderMutation {
    /// Change flags on a message.
    SetFlags {
        /// Target message.
        id: MessageId,
        /// Flags to set (full set — not a delta).
        flags: Vec<String>,
    },
    /// Move a message.
    Move {
        /// Target message.
        id: MessageId,
        /// New mailbox.
        to: MailboxId,
    },
    /// Permanently delete.
    Purge {
        /// Target message.
        id: MessageId,
    },
}

/// The provider contract.
#[async_trait]
pub trait Provider: Send + Sync {
    /// Short identifier (`"local"`, `"imap"`, `"gmail"`, `"jmap"`).
    fn kind(&self) -> &str;

    /// List mailboxes visible to this account.
    async fn discover_mailboxes(
        &self,
        account: &AccountId,
    ) -> Result<Vec<DiscoveredMailbox>, ProviderError>;

    /// Fetch one window of messages. The engine chooses the window
    /// size and shape through the `plan` parameter; the provider
    /// honours it and hands back the next cursor.
    async fn fetch_window(
        &self,
        account: &AccountId,
        mailbox: &MailboxId,
        plan: &FetchPlan,
    ) -> Result<FetchResult, ProviderError>;

    /// Return every change the provider knows about since the
    /// given cursor. The engine's reconnect loop drives this.
    async fn watch_changes(
        &self,
        account: &AccountId,
        cursor: &SyncCursor,
    ) -> Result<Vec<ProviderChange>, ProviderError>;

    /// Replay a mutation to the upstream provider.
    async fn apply_mutation(
        &self,
        account: &AccountId,
        mutation: &ProviderMutation,
    ) -> Result<(), ProviderError>;
}

/// Engine-side fetch plan.
#[derive(Debug, Clone)]
pub struct FetchPlan {
    /// Opaque cursor the engine persists.
    pub cursor: Option<SyncCursor>,
    /// Maximum messages to fetch in this window.
    pub max_messages: u32,
}

/// Result of one fetch.
#[derive(Debug, Clone)]
pub struct FetchResult {
    /// Messages fetched, in order.
    pub messages: Vec<FetchedMessage>,
    /// Cursor to persist for the next call.
    pub next_cursor: SyncCursor,
    /// `true` when the provider has more messages behind this
    /// cursor; the engine can call again.
    pub has_more: bool,
}
