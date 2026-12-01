//! # Host-side email service (E3)
//!
//! Composes the leaf crates (`wasmos-email-types`,
//! `wasmos-email-mime`, `wasmos-email-store`, `wasmos-email-sync`)
//! behind a grant-gated dispatcher.
//!
//! ## Authority dimensions (ADR-007)
//!
//! Every mutable operation requires the correct [`Authority`]
//! dimension in the caller's [`Grant`]. The dimensions are
//! independent: a read grant does not imply mutate, mutate does not
//! imply purge, and so on.
//!
//! ## Credential discipline (EMAIL-I1, S-02)
//!
//! Nothing in this crate returns a provider credential through any
//! public API. `wasmos-tokens` wiring is reachable only via a
//! `Provider` trait the host plugs in — guests see events,
//! messages, mailboxes, drafts; never a token or a raw provider
//! response.
//!
//! ## Cross-account isolation (SEC-01, S-01)
//!
//! Every call carries a `Grant` whose `account` field is checked
//! against the row's `account_id` before any data returns. The
//! store layer enforces it a second time at the blob boundary.

#![forbid(unsafe_code)]
#![warn(rust_2018_idioms)]

pub mod audit;
pub mod drafts;
pub mod events;
pub mod grant;
pub mod search;
pub mod service;
pub mod submission;

pub use audit::{AuditEntry, AuditKind, AuditLog, InMemoryAuditLog};
pub use drafts::{DraftError, DraftRecord, DraftService, DraftState};
pub use events::{EventCursor, EventStream, EventSubscriber};
pub use grant::{Authority, AuthoritySet, Grant, GrantError, MailboxFilter};
pub use search::SearchQuery;
pub use service::{EmailService, ServiceError};
pub use submission::{SubmissionOutcome, SubmissionRecord, SubmissionService, SubmissionSink};
