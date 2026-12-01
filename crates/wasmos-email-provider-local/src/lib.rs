//! # Local-only provider adapter
//!
//! No network I/O. Simulates an account whose messages all live in
//! a `Vec<FetchedMessage>` the caller seeds. Satisfies F-06
//! (local-only accounts + EML import) and provides the first
//! `Provider` impl to witness ADR-003 provider independence.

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

/// In-memory local provider. Thread-safe.
pub struct LocalProvider {
    state: Mutex<LocalState>,
}

struct LocalState {
    mailboxes: Vec<DiscoveredMailbox>,
    messages_by_mailbox: HashMap<MailboxId, Vec<FetchedMessage>>,
    pending_changes: Vec<ProviderChange>,
    applied_mutations: Vec<ProviderMutation>,
}

impl Default for LocalProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalProvider {
    /// Construct an empty local account.
    pub fn new() -> Self {
        Self {
            state: Mutex::new(LocalState {
                mailboxes: vec![DiscoveredMailbox {
                    id: MailboxId::from("INBOX"),
                    name: "INBOX".to_owned(),
                    role: "inbox".to_owned(),
                }],
                messages_by_mailbox: HashMap::new(),
                pending_changes: Vec::new(),
                applied_mutations: Vec::new(),
            }),
        }
    }

    /// Seed messages into a mailbox.
    pub fn seed(&self, mailbox: MailboxId, messages: Vec<FetchedMessage>) {
        let mut s = self.state.lock().unwrap();
        if !s.mailboxes.iter().any(|m| m.id == mailbox) {
            s.mailboxes.push(DiscoveredMailbox {
                id: mailbox.clone(),
                name: mailbox.as_str().to_owned(),
                role: "custom".to_owned(),
            });
        }
        s.messages_by_mailbox
            .entry(mailbox)
            .or_default()
            .extend(messages);
    }

    /// Queue a change for the next `watch_changes` call.
    pub fn queue_change(&self, change: ProviderChange) {
        self.state.lock().unwrap().pending_changes.push(change);
    }

    /// Return every mutation `apply_mutation` has seen.
    pub fn applied_mutations(&self) -> Vec<ProviderMutation> {
        self.state.lock().unwrap().applied_mutations.clone()
    }
}

#[async_trait]
impl Provider for LocalProvider {
    fn kind(&self) -> &str {
        "local"
    }

    async fn discover_mailboxes(
        &self,
        _account: &AccountId,
    ) -> Result<Vec<DiscoveredMailbox>, ProviderError> {
        Ok(self.state.lock().unwrap().mailboxes.clone())
    }

    async fn fetch_window(
        &self,
        _account: &AccountId,
        mailbox: &MailboxId,
        plan: &FetchPlan,
    ) -> Result<FetchResult, ProviderError> {
        let state = self.state.lock().unwrap();
        let all = state
            .messages_by_mailbox
            .get(mailbox)
            .cloned()
            .unwrap_or_default();
        let offset: usize = plan
            .cursor
            .as_ref()
            .and_then(|c| std::str::from_utf8(&c.token).ok())
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let page_size = plan.max_messages as usize;
        let end = (offset + page_size).min(all.len());
        let page: Vec<_> = if offset < all.len() {
            all[offset..end].to_vec()
        } else {
            Vec::new()
        };
        let next_offset = end;
        let has_more = next_offset < all.len();
        Ok(FetchResult {
            messages: page,
            next_cursor: SyncCursor {
                token: next_offset.to_string().into_bytes(),
            },
            has_more,
        })
    }

    async fn watch_changes(
        &self,
        _account: &AccountId,
        _cursor: &SyncCursor,
    ) -> Result<Vec<ProviderChange>, ProviderError> {
        let mut state = self.state.lock().unwrap();
        let drained = std::mem::take(&mut state.pending_changes);
        Ok(drained)
    }

    async fn apply_mutation(
        &self,
        _account: &AccountId,
        mutation: &ProviderMutation,
    ) -> Result<(), ProviderError> {
        self.state
            .lock()
            .unwrap()
            .applied_mutations
            .push(mutation.clone());
        Ok(())
    }
}
