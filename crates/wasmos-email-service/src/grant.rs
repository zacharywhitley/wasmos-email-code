//! Grant + authority-dimension model (ADR-007).
//!
//! A guest holds one or more [`Grant`]s. Each grant pins:
//!
//! - An [`AccountId`] it may touch.
//! - A [`MailboxFilter`] narrowing which mailboxes it may touch
//!   inside that account.
//! - An [`AuthoritySet`] listing which operations it may invoke.
//!
//! Enforcement is per-call: the service checks the grant on every
//! WIT method entry; a mismatch returns
//! [`GrantError::NotAuthorized`] before any data reads.

use std::collections::BTreeSet;

use wasmos_email_types::{AccountId, MailboxId};

/// Independent operation classes that can be independently granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Authority {
    /// Read messages, mailboxes, attachments, events.
    Read,
    /// Move messages, change flags, update drafts. Does NOT imply
    /// permanent deletion (which is [`Self::Purge`]).
    Mutate,
    /// Permanently delete messages. Cannot be derived from
    /// [`Self::Mutate`].
    Purge,
    /// Submit outbound messages through SMTP / Gmail / Graph.
    Send,
    /// Administrative calls (register accounts, issue sub-grants,
    /// trigger rebuild, prune).
    Admin,
}

/// Set of authorities a grant holds. Backed by [`BTreeSet`] for
/// deterministic serialization.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthoritySet {
    set: BTreeSet<Authority>,
}

impl AuthoritySet {
    /// Empty set.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Set containing just the given authority.
    pub fn just(a: Authority) -> Self {
        let mut s = Self::empty();
        s.set.insert(a);
        s
    }

    /// Add an authority, returning `self` for chaining.
    pub fn with(mut self, a: Authority) -> Self {
        self.set.insert(a);
        self
    }

    /// `true` when the set contains the given authority.
    pub fn allows(&self, a: Authority) -> bool {
        self.set.contains(&a)
    }
}

/// Mailbox-level filter inside a grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailboxFilter {
    /// Grant covers every mailbox in the account.
    All,
    /// Grant covers only the listed mailboxes.
    Only(Vec<MailboxId>),
}

impl MailboxFilter {
    /// `true` when `mailbox` is covered by this filter.
    pub fn allows(&self, mailbox: &MailboxId) -> bool {
        match self {
            MailboxFilter::All => true,
            MailboxFilter::Only(list) => list.iter().any(|m| m == mailbox),
        }
    }
}

/// A capability grant. Narrowing: an `Admin` grant on account X may
/// issue sub-grants on account X, but never on any other account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    /// Which account this grant covers.
    pub account: AccountId,
    /// Which operations it permits.
    pub authorities: AuthoritySet,
    /// Which mailboxes it covers.
    pub mailboxes: MailboxFilter,
}

impl Grant {
    /// Check `self` grants `authority` on `account`. Returns the
    /// appropriate `GrantError` otherwise.
    pub fn check(&self, authority: Authority, account: &AccountId) -> Result<(), GrantError> {
        if &self.account != account {
            return Err(GrantError::AccountMismatch);
        }
        if !self.authorities.allows(authority) {
            return Err(GrantError::NotAuthorized { needed: authority });
        }
        Ok(())
    }

    /// Check `self` grants `authority` and covers `mailbox`.
    pub fn check_mailbox(
        &self,
        authority: Authority,
        account: &AccountId,
        mailbox: &MailboxId,
    ) -> Result<(), GrantError> {
        self.check(authority, account)?;
        if !self.mailboxes.allows(mailbox) {
            return Err(GrantError::MailboxOutOfScope);
        }
        Ok(())
    }

    /// `Admin` is the only authority permitted to issue sub-grants.
    pub fn may_delegate(&self) -> bool {
        self.authorities.allows(Authority::Admin)
    }
}

/// Reasons a grant check failed.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum GrantError {
    /// The grant is for a different account.
    #[error("account mismatch")]
    AccountMismatch,
    /// The grant does not carry the needed authority dimension.
    #[error("not authorized: need {needed:?}")]
    NotAuthorized {
        /// Authority the call required.
        needed: Authority,
    },
    /// The grant's mailbox filter excludes the target.
    #[error("mailbox out of scope")]
    MailboxOutOfScope,
}
