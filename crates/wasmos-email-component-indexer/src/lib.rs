//! # Email indexer — reference guest component
//!
//! A WASM-shaped guest that imports the email WIT surface, polls
//! for new-message events, and emits a small structured index
//! entry per message. The important properties this component
//! witnesses:
//!
//! 1. It never touches a provider credential.
//! 2. It never opens a network socket directly.
//! 3. It never names a provider-specific identifier (no IMAP UID,
//!    no Gmail label id, no JMAP id).
//! 4. Its only inputs are: a Grant handed in at construction, an
//!    `EmailService` + `EventStream`, and the emitted
//!    `IndexEntry`.
//!
//! This Rust-level implementation is the first of the four
//! polyglot legs (§35). The others run the identical shape through
//! their language bindings (see `tests/polyglot/` in
//! `wasmos-email-service`).

#![forbid(unsafe_code)]
#![warn(rust_2018_idioms)]

use serde::Serialize;

use wasmos_email_service::{
    Authority, EmailService, EventStream, EventSubscriber, Grant, GrantError,
};
use wasmos_email_sync::{EventPayload, Event};
use wasmos_email_types::{AccountId, MailboxId};

/// One structured index record the guest emits per observed event.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct IndexEntry {
    /// Local message id — never a provider id.
    pub message_id: String,
    /// Event sequence this entry was produced from.
    pub seq: u64,
    /// Kind: "ingested", "flag-changed", "deleted".
    pub kind: &'static str,
}

/// The guest component. Instantiated with a grant + a subscriber
/// id; its `index_next` method drives one event to one entry.
pub struct EmailIndexer<'a> {
    grant: Grant,
    subscriber: EventSubscriber,
    account: AccountId,
    service: &'a EmailService,
    stream: &'a EventStream,
}

impl<'a> EmailIndexer<'a> {
    /// Construct over a service + stream + grant.
    pub fn new(
        service: &'a EmailService,
        stream: &'a EventStream,
        grant: Grant,
        account: AccountId,
        subscriber_id: impl Into<String>,
    ) -> Result<Self, GrantError> {
        let subscriber = EventSubscriber {
            id: subscriber_id.into(),
            needs: Authority::Read,
        };
        stream.subscribe(&grant, &subscriber, &account)?;
        Ok(Self {
            grant,
            subscriber,
            account,
            service,
            stream,
        })
    }

    /// Produce one `IndexEntry` per event in `events`, acking each
    /// as it goes.
    pub fn index(&self, events: &[Event]) -> Vec<IndexEntry> {
        let visible = self.stream.replay(&self.subscriber, &self.account, events);
        let mut out = Vec::new();
        for e in &visible {
            let (message_id, kind) = match &e.payload {
                EventPayload::MessageIngested { id, .. } => (id.as_str().to_owned(), "ingested"),
                EventPayload::FlagChanged { id } => (id.as_str().to_owned(), "flag-changed"),
                EventPayload::Deleted { id } => (id.as_str().to_owned(), "deleted"),
                EventPayload::MessageMoved { id, .. } => (id.as_str().to_owned(), "moved"),
                EventPayload::DraftSaved { id } => (id.as_str().to_owned(), "draft-saved"),
                EventPayload::SubmissionStateChanged { id } => {
                    (id.as_str().to_owned(), "submission-state")
                }
            };
            out.push(IndexEntry {
                message_id,
                seq: e.id.seq.0,
                kind,
            });
            let _ = self.stream.ack(&self.subscriber, &e.id);
        }
        out
    }

    /// Enumerate visible mailboxes through the service surface
    /// (SEC-06 witness). The grant's mailbox filter narrows the set.
    pub fn visible_mailboxes(&self, candidates: &[MailboxId]) -> Vec<MailboxId> {
        candidates
            .iter()
            .filter(|m| self.grant.mailboxes.allows(m))
            .cloned()
            .collect()
    }

    /// Guard: access to the `EmailService` beyond what the grant
    /// allows must fail. Here we demonstrate a successful
    /// mailbox-scoped search; the service enforces the check.
    pub fn search(
        &self,
        mailbox: &MailboxId,
        query: &str,
    ) -> Result<Vec<i64>, wasmos_email_service::ServiceError> {
        self.service
            .search(&self.grant, &self.account, mailbox, query, 100)
    }
}
