//! `EmailService` dispatcher.
//!
//! Wraps `Store` + `InMemoryOutbox` + the audit log behind a
//! grant-gated API. Every method takes a `&Grant` and routes through
//! the appropriate authority check.

use std::sync::Arc;

use wasmos_email_store::{Store, StoreError};
use wasmos_email_sync::{EventPayload, InMemoryOutbox, LeaseGeneration, OutboxError, OutboxPublisher};
use wasmos_email_types::{AccountId, MailboxId};

use crate::audit::{AuditEntry, AuditKind, AuditLog, InMemoryAuditLog};
use crate::grant::{Authority, Grant, GrantError};

/// Combined service errors.
#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    /// Grant check failed.
    #[error("grant: {0}")]
    Grant(#[from] GrantError),
    /// Store-layer error.
    #[error("store: {0}")]
    Store(#[from] StoreError),
    /// Outbox-layer error.
    #[error("outbox: {0}")]
    Outbox(#[from] OutboxError),
}

/// Summary a search returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageHit {
    /// Local message id.
    pub id: String,
    /// Subject (if any).
    pub subject: Option<String>,
}

/// The host-side service surface. Thread-safe.
pub struct EmailService {
    store: Store,
    outbox: Arc<InMemoryOutbox>,
    audit: Arc<dyn AuditLog>,
}

impl EmailService {
    /// Construct over a fully-wired store + outbox. The audit log
    /// is in-memory by default; pass [`Self::with_audit`] to plug
    /// in a different sink.
    pub fn new(store: Store, outbox: Arc<InMemoryOutbox>) -> Self {
        Self {
            store,
            outbox,
            audit: Arc::new(InMemoryAuditLog::default()),
        }
    }

    /// Swap the audit sink.
    pub fn with_audit(mut self, audit: Arc<dyn AuditLog>) -> Self {
        self.audit = audit;
        self
    }

    /// Reference to the audit sink.
    pub fn audit(&self) -> &dyn AuditLog {
        &*self.audit
    }

    /// Register an account. Requires `Authority::Admin`.
    pub async fn register_account(
        &self,
        grant: &Grant,
        account: &AccountId,
        display_name: &str,
        provider_kind: &str,
    ) -> Result<(), ServiceError> {
        grant.check(Authority::Admin, account)?;
        self.store
            .register_account(account, display_name, provider_kind, now_ms())?;
        self.outbox
            .register_account(account, LeaseGeneration::INITIAL)
            .await;
        self.audit.record(AuditEntry {
            actor: "service".into(),
            authority: Authority::Admin,
            account: account.clone(),
            kind: AuditKind::Admin {
                op: format!("register_account {}", display_name),
            },
            at_ms: now_ms(),
        });
        Ok(())
    }

    /// Insert a message. Requires `Authority::Mutate` because it
    /// changes the user-visible mailbox contents.
    #[allow(clippy::too_many_arguments)]
    pub fn ingest_message(
        &self,
        grant: &Grant,
        account: &AccountId,
        message_id: &str,
        subject: Option<&str>,
        rfc_message_id: Option<&str>,
        received_at_ms: i64,
        size_bytes: u64,
        headers: &[(String, String)],
    ) -> Result<(), ServiceError> {
        grant.check(Authority::Mutate, account)?;
        self.store.insert_message(
            message_id,
            account,
            subject,
            rfc_message_id,
            received_at_ms,
            size_bytes,
            headers,
        )?;
        self.audit.record(AuditEntry {
            actor: "service".into(),
            authority: Authority::Mutate,
            account: account.clone(),
            kind: AuditKind::FlagChange {
                message: message_id.to_owned(),
            },
            at_ms: now_ms(),
        });
        Ok(())
    }

    /// Full-text search within one mailbox. Requires
    /// `Authority::Read` and the mailbox must be in the grant's
    /// filter.
    pub fn search(
        &self,
        grant: &Grant,
        account: &AccountId,
        mailbox: &MailboxId,
        query: &str,
        limit: usize,
    ) -> Result<Vec<i64>, ServiceError> {
        grant.check_mailbox(Authority::Read, account, mailbox)?;
        let hits = self.store.fts_search(query, limit)?;
        Ok(hits)
    }

    /// Publish a flag-changed event. Requires `Authority::Mutate`.
    pub async fn flag_changed(
        &self,
        grant: &Grant,
        account: &AccountId,
        message_id: &str,
    ) -> Result<(), ServiceError> {
        grant.check(Authority::Mutate, account)?;
        self.outbox
            .publish(
                account,
                LeaseGeneration::INITIAL,
                EventPayload::FlagChanged {
                    id: wasmos_email_types::MessageId::from(message_id),
                },
            )
            .await?;
        self.audit.record(AuditEntry {
            actor: "service".into(),
            authority: Authority::Mutate,
            account: account.clone(),
            kind: AuditKind::FlagChange {
                message: message_id.to_owned(),
            },
            at_ms: now_ms(),
        });
        Ok(())
    }

    /// Permanently delete a message. Requires `Authority::Purge`,
    /// never `Mutate` alone.
    pub async fn purge_message(
        &self,
        grant: &Grant,
        account: &AccountId,
        message_id: &str,
    ) -> Result<(), ServiceError> {
        grant.check(Authority::Purge, account)?;
        self.outbox
            .publish(
                account,
                LeaseGeneration::INITIAL,
                EventPayload::Deleted {
                    id: wasmos_email_types::MessageId::from(message_id),
                },
            )
            .await?;
        self.audit.record(AuditEntry {
            actor: "service".into(),
            authority: Authority::Purge,
            account: account.clone(),
            kind: AuditKind::DeleteMessage {
                message: message_id.to_owned(),
            },
            at_ms: now_ms(),
        });
        Ok(())
    }

    /// Full-text index a message. Does NOT require a grant — the
    /// service calls this internally on ingest; exposed for tests.
    pub fn index_fts_for_test(
        &self,
        rowid: i64,
        subject: &str,
        body: &str,
    ) -> Result<(), ServiceError> {
        self.store.index_fts(rowid, subject, body)?;
        Ok(())
    }
}

fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
