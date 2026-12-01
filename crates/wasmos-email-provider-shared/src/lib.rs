//! # Canonical sync engine
//!
//! Drives any `Provider` impl through the same four-stage loop:
//! discover → fetch → reconcile → replay. Keeps the on-disk model
//! identical across providers (A-04).

#![forbid(unsafe_code)]
#![warn(rust_2018_idioms)]

use std::sync::Arc;

use wasmos_email_provider_trait::{
    FetchPlan, Provider, ProviderChange, ProviderError, ProviderMutation, SyncCursor,
};
use wasmos_email_store::Store;
use wasmos_email_types::{AccountId, MailboxId};

/// The sync engine. Holds an `Arc<Store>` so a mutation can touch
/// both the store and the provider inside one loop iteration.
pub struct SyncEngine {
    store: Arc<Store>,
}

impl SyncEngine {
    /// Construct over a shared store handle.
    pub fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    /// Run one full-window fetch pass. Stops when the provider
    /// reports `has_more = false`.
    pub async fn fetch_all(
        &self,
        provider: &dyn Provider,
        account: &AccountId,
        mailbox: &MailboxId,
        page_size: u32,
    ) -> Result<u32, ProviderError> {
        let mut cursor: Option<SyncCursor> = None;
        let mut total = 0u32;
        loop {
            let plan = FetchPlan {
                cursor: cursor.clone(),
                max_messages: page_size,
            };
            let result = provider.fetch_window(account, mailbox, &plan).await?;
            for msg in &result.messages {
                self.ingest(account, msg)?;
                total += 1;
            }
            cursor = Some(result.next_cursor);
            if !result.has_more {
                break;
            }
        }
        Ok(total)
    }

    /// Reconcile a batch of provider-side changes into the local
    /// store. Returns the number applied.
    pub async fn reconcile(
        &self,
        provider: &dyn Provider,
        account: &AccountId,
        cursor: &SyncCursor,
    ) -> Result<usize, ProviderError> {
        let changes = provider.watch_changes(account, cursor).await?;
        let n = changes.len();
        for change in changes {
            self.apply_change(account, change);
        }
        Ok(n)
    }

    /// Replay a local mutation through the provider.
    pub async fn replay(
        &self,
        provider: &dyn Provider,
        account: &AccountId,
        mutation: &ProviderMutation,
    ) -> Result<(), ProviderError> {
        provider.apply_mutation(account, mutation).await
    }

    fn ingest(
        &self,
        account: &AccountId,
        msg: &wasmos_email_provider_trait::FetchedMessage,
    ) -> Result<(), ProviderError> {
        self.store
            .insert_message(
                msg.id.as_str(),
                account,
                msg.subject.as_deref(),
                msg.rfc_message_id.as_ref().map(|r| r.as_str()),
                msg.received_at_ms,
                msg.size_bytes,
                &[],
            )
            .map_err(|e| {
                ProviderError::Email(wasmos_email_types::EmailError::sanitized(
                    wasmos_email_types::ErrorCode::StorageError,
                    format!("ingest: {}", e),
                ))
            })?;
        Ok(())
    }

    fn apply_change(&self, _account: &AccountId, change: ProviderChange) {
        // Minimal; richer handling lands in E4-S2 with the IMAP impl.
        log::debug!("reconcile applied: {:?}", change);
    }
}
