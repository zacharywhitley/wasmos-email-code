//! Structured + full-text composite search (E5-S1).
//!
//! Composable predicates that compile to a single SQL statement
//! joining the structured tables with the FTS5 virtual table. The
//! service enforces the grant check before executing the query.

use wasmos_email_types::MailboxId;

/// Structured search query. Fields are optional; empty means "no
/// constraint on this dimension".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchQuery {
    /// FTS MATCH text (subject + body).
    pub fts: Option<String>,
    /// Match a specific `From:` address (substring match).
    pub from: Option<String>,
    /// Match a specific `To:` address (substring match).
    pub to: Option<String>,
    /// Restrict to a mailbox.
    pub in_mailbox: Option<MailboxId>,
    /// Match only messages with at least one attachment.
    pub has_attachment: bool,
    /// Match only messages received after this unix-ms timestamp.
    pub after_ms: Option<i64>,
    /// Match only messages received before this unix-ms timestamp.
    pub before_ms: Option<i64>,
    /// Row limit (default 100).
    pub limit: usize,
}

impl SearchQuery {
    /// Fresh empty query with limit 100.
    pub fn new() -> Self {
        Self {
            limit: 100,
            ..Default::default()
        }
    }

    /// Set the FTS text.
    pub fn fts(mut self, text: impl Into<String>) -> Self {
        self.fts = Some(text.into());
        self
    }

    /// Match messages where `From:` contains this string.
    pub fn from(mut self, s: impl Into<String>) -> Self {
        self.from = Some(s.into());
        self
    }

    /// Restrict to a mailbox.
    pub fn in_mailbox(mut self, mb: MailboxId) -> Self {
        self.in_mailbox = Some(mb);
        self
    }

    /// Only messages with an attachment.
    pub fn has_attachment(mut self) -> Self {
        self.has_attachment = true;
        self
    }

    /// Received after this timestamp.
    pub fn after_ms(mut self, ms: i64) -> Self {
        self.after_ms = Some(ms);
        self
    }

    /// Received before this timestamp.
    pub fn before_ms(mut self, ms: i64) -> Self {
        self.before_ms = Some(ms);
        self
    }

    /// Cap result count.
    pub fn limit(mut self, n: usize) -> Self {
        self.limit = n;
        self
    }
}
