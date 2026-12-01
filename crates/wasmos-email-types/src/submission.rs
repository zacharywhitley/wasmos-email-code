//! Outbound submission record.
//!
//! One [`Submission`] row per draft-send attempt sequence. The id is
//! stable across the retry loop (directive §7.11) so clients can
//! poll or cancel without racing the provider id.
//!
//! The record is append-only after terminal state: on terminal
//! failure the author edits the draft and (per `wasmos-email-sync`
//! outbox semantics) a new [`crate::SubmissionId`] is minted —
//! the old row stays as audit history. The pattern mirrors
//! `wasmos:host/durable-events` (ADR-012, §9.5 outbox).

use crate::error::EmailError;
use crate::id::{AccountId, DraftId, MessageId, ProviderMessageId, SubmissionId};
use crate::timestamp::Timestamp;

/// Submission lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum SubmissionState {
    /// Queued locally; waiting for the sender to pick it up.
    Queued,
    /// Handed to the provider adapter; the wire send is in flight.
    Sending,
    /// Provider accepted the message. [`Submission::delivered_message`]
    /// is populated.
    Sent,
    /// Last attempt failed with a transient error; another attempt
    /// is scheduled. The retry policy (max attempts, backoff) is
    /// enforced by the outbox publisher (`wasmos-email-sync`);
    /// this record only reports current state.
    Retrying,
    /// Last attempt failed with a non-retryable error, or the retry
    /// budget was exhausted. See [`Submission::last_error`].
    Failed,
    /// Author cancelled the submission before it reached a terminal
    /// state.
    Cancelled,
}

impl SubmissionState {
    /// `true` when the record will not transition further on its own.
    /// Clients polling for completion can stop on any terminal state.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            SubmissionState::Sent | SubmissionState::Failed | SubmissionState::Cancelled
        )
    }
}

/// One outbound-send record.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Submission {
    /// Local primary key. Stable across the record's lifetime.
    pub id: SubmissionId,

    /// The draft being submitted.
    pub draft: DraftId,

    /// Submitting account. May differ from the draft's `account` if
    /// a "send as" identity is selected.
    pub account: AccountId,

    /// Current state.
    pub state: SubmissionState,

    /// Number of send attempts made so far. A new [`Submission`] row
    /// starts at `0` and increments once per handoff to the provider
    /// adapter.
    pub attempts: u32,

    /// On a terminal failure or the latest retrying state, the error
    /// classified at the adapter boundary.
    pub last_error: Option<EmailError>,

    /// Set on [`SubmissionState::Sent`]: the provider's own id for
    /// the delivered message (SMTP `Message-ID` from the receipt
    /// line, Gmail `id`, Graph `id`, JMAP `id`).
    pub provider_message_id: Option<ProviderMessageId>,

    /// Set on [`SubmissionState::Sent`] once the provider's Sent
    /// mailbox has been scanned and the delivered message's
    /// canonical identity reconciled (directive §7.11 finalize).
    pub delivered_message: Option<MessageId>,

    /// When the row was created.
    pub created_at: Timestamp,

    /// When the row last state-transitioned.
    pub updated_at: Timestamp,

    /// When the row entered a terminal state. `None` while in
    /// flight.
    pub finalized_at: Option<Timestamp>,
}
