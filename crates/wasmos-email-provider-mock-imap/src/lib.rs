//! # Mock-IMAP provider
//!
//! Implements `Provider` with IMAP-shaped semantics (UID validity,
//! monotonically-increasing UIDs, STORE / MOVE / EXPUNGE) without
//! going through the TCP wire. Used by the contract suite to
//! witness A-04 — the canonical engine drives both the local
//! provider (list-of-messages, no UIDs) and this provider
//! (UID-addressed) identically.
//!
//! A real IMAP provider lands in a follow-on slice against a
//! Dovecot fixture; this impl shares the same canonical shape, so
//! the swap is a drop-in once fixtures are available.

#![forbid(unsafe_code)]
#![warn(rust_2018_idioms)]

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;

use wasmos_email_provider_trait::{
    DiscoveredMailbox, FetchPlan, FetchResult, FetchedMessage, Provider, ProviderChange,
    ProviderError, ProviderMutation, SyncCursor,
};
use wasmos_email_types::{AccountId, MailboxId};

/// One IMAP-shaped mailbox: UID validity + monotone next-uid + UID → message map.
#[derive(Debug)]
struct ImapMailbox {
    uid_validity: u64,
    next_uid: u64,
    messages: Vec<(u64, FetchedMessage)>,
    mutations: Vec<ProviderMutation>,
}

/// Mock-IMAP provider.
pub struct MockImapProvider {
    state: Mutex<HashMap<MailboxId, ImapMailbox>>,
}

impl Default for MockImapProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl MockImapProvider {
    /// Construct empty.
    pub fn new() -> Self {
        Self {
            state: Mutex::new(HashMap::new()),
        }
    }

    /// Seed a mailbox with messages. Each gets an auto-assigned UID
    /// above `next_uid`.
    pub fn seed(&self, mailbox: MailboxId, messages: Vec<FetchedMessage>) {
        let mut s = self.state.lock().unwrap();
        let mb = s.entry(mailbox).or_insert_with(|| ImapMailbox {
            uid_validity: 1,
            next_uid: 1,
            messages: Vec::new(),
            mutations: Vec::new(),
        });
        for msg in messages {
            let uid = mb.next_uid;
            mb.next_uid += 1;
            mb.messages.push((uid, msg));
        }
    }

    /// Simulate a UIDVALIDITY change by incrementing the mailbox's
    /// validity cookie. The canonical engine must treat it as a
    /// full reset.
    pub fn bump_uid_validity(&self, mailbox: &MailboxId) {
        if let Some(mb) = self.state.lock().unwrap().get_mut(mailbox) {
            mb.uid_validity += 1;
        }
    }
}

#[async_trait]
impl Provider for MockImapProvider {
    fn kind(&self) -> &str {
        "mock-imap"
    }

    async fn discover_mailboxes(
        &self,
        _account: &AccountId,
    ) -> Result<Vec<DiscoveredMailbox>, ProviderError> {
        let s = self.state.lock().unwrap();
        let mut out: Vec<_> = s
            .keys()
            .cloned()
            .map(|id| DiscoveredMailbox {
                name: id.as_str().to_owned(),
                role: match id.as_str() {
                    "INBOX" => "inbox".to_owned(),
                    "Sent" => "sent".to_owned(),
                    _ => "custom".to_owned(),
                },
                id,
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    async fn fetch_window(
        &self,
        _account: &AccountId,
        mailbox: &MailboxId,
        plan: &FetchPlan,
    ) -> Result<FetchResult, ProviderError> {
        let s = self.state.lock().unwrap();
        let mb = s.get(mailbox).ok_or_else(|| {
            ProviderError::Email(wasmos_email_types::EmailError::sanitized(
                wasmos_email_types::ErrorCode::NotFound,
                "mailbox",
            ))
        })?;
        // Cursor token format: "<uid_validity>:<last_uid>". If uid
        // validity shifted since the cursor was issued, surface a
        // UidValidityChanged error.
        let (cursor_validity, cursor_uid) = plan
            .cursor
            .as_ref()
            .and_then(|c| std::str::from_utf8(&c.token).ok())
            .and_then(|s| {
                let (v, u) = s.split_once(':')?;
                Some((v.parse::<u64>().ok()?, u.parse::<u64>().ok()?))
            })
            .unwrap_or((mb.uid_validity, 0));
        if cursor_validity != mb.uid_validity {
            return Err(ProviderError::UidValidityChanged);
        }
        let page_size = plan.max_messages as usize;
        let page: Vec<_> = mb
            .messages
            .iter()
            .filter(|(uid, _)| *uid > cursor_uid)
            .take(page_size)
            .collect();
        let last_uid = page.last().map(|(u, _)| *u).unwrap_or(cursor_uid);
        let has_more = mb.messages.iter().any(|(uid, _)| *uid > last_uid);
        let messages: Vec<FetchedMessage> = page.into_iter().map(|(_, m)| m.clone()).collect();
        Ok(FetchResult {
            messages,
            next_cursor: SyncCursor {
                token: format!("{}:{}", mb.uid_validity, last_uid).into_bytes(),
            },
            has_more,
        })
    }

    async fn watch_changes(
        &self,
        _account: &AccountId,
        _cursor: &SyncCursor,
    ) -> Result<Vec<ProviderChange>, ProviderError> {
        Ok(Vec::new())
    }

    async fn apply_mutation(
        &self,
        _account: &AccountId,
        mutation: &ProviderMutation,
    ) -> Result<(), ProviderError> {
        let mut s = self.state.lock().unwrap();
        for mb in s.values_mut() {
            mb.mutations.push(mutation.clone());
        }
        Ok(())
    }
}
