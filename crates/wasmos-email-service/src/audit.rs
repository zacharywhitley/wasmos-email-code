//! Mutation audit log (S-03 witness).
//!
//! Every mutable operation records
//! `{actor, authority, target, before_hash, after_hash}`. For the
//! in-memory impl the records live in a `Mutex<Vec<AuditEntry>>`;
//! the SQLite-backed impl (E4+) writes to an `audit_log` table.

use std::sync::Mutex;

use wasmos_email_types::AccountId;

use crate::grant::Authority;

/// Kind of mutation being audited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditKind {
    /// Message moved between mailboxes.
    MoveMessage {
        /// Message id.
        message: String,
    },
    /// Message permanently deleted.
    DeleteMessage {
        /// Message id.
        message: String,
    },
    /// Flags changed on a message.
    FlagChange {
        /// Message id.
        message: String,
    },
    /// Draft saved.
    DraftSave {
        /// Draft id.
        draft: String,
    },
    /// Submission state transitioned.
    SubmissionState {
        /// Submission id.
        submission: String,
    },
    /// Administrative operation (register account, issue grant).
    Admin {
        /// Human-readable summary.
        op: String,
    },
}

/// One audit log entry.
#[derive(Debug, Clone)]
pub struct AuditEntry {
    /// Who performed the operation (component id / human / grant id).
    pub actor: String,
    /// Which authority dimension was used.
    pub authority: Authority,
    /// Account the mutation targeted.
    pub account: AccountId,
    /// Operation kind.
    pub kind: AuditKind,
    /// Logical timestamp (millisecond epoch).
    pub at_ms: i64,
}

/// Contract for an audit log sink.
pub trait AuditLog: Send + Sync {
    /// Record `entry`.
    fn record(&self, entry: AuditEntry);

    /// Return every entry currently in the log, in order.
    fn entries(&self) -> Vec<AuditEntry>;
}

/// In-memory audit log. Lives as long as the service.
#[derive(Default)]
pub struct InMemoryAuditLog {
    inner: Mutex<Vec<AuditEntry>>,
}

impl AuditLog for InMemoryAuditLog {
    fn record(&self, entry: AuditEntry) {
        self.inner.lock().unwrap().push(entry);
    }

    fn entries(&self) -> Vec<AuditEntry> {
        self.inner.lock().unwrap().clone()
    }
}
