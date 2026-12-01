//! Submission subsystem (E6-S2): transactional outbox for
//! outbound messages + ambiguous-outcome preservation (ADR-009 /
//! SEND-11) + duplicate-send prevention (R03).

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;

use wasmos_email_types::{AccountId, DraftId, SubmissionId};

use crate::drafts::{DraftService, DraftState};

/// Outcome of a submission attempt, preserved verbatim per ADR-009.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmissionOutcome {
    /// Accepted by upstream.
    Sent {
        /// Provider's own message id.
        provider_message_id: String,
    },
    /// Rejected by upstream with a durable code.
    Rejected {
        /// SMTP code or equivalent.
        code: u16,
        /// Human-readable reason.
        reason: String,
    },
    /// Transport closed between DATA and 250; whether the message
    /// arrived is unknown. The app decides retry policy.
    Ambiguous {
        /// Bytes we got onto the wire before the close.
        bytes_sent: u64,
    },
}

/// State a submission row holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmissionRecord {
    /// Local id.
    pub id: SubmissionId,
    /// Draft we built from.
    pub draft: DraftId,
    /// Current outcome (last attempt). `None` = not yet attempted.
    pub outcome: Option<SubmissionOutcome>,
    /// Attempt count.
    pub attempts: u32,
    /// Bytes of the built MIME blob — reserved for the SQLite
    /// `submissions` table.
    pub mime_size: u64,
}

/// Sink the submission subsystem writes to. In production this is
/// an SMTP or Gmail/Graph adapter; in tests, a mock.
#[async_trait]
pub trait SubmissionSink: Send + Sync {
    /// Send the message. Returns an outcome.
    async fn send(&self, mime: &[u8]) -> SubmissionOutcome;
    /// Query whether upstream has the message already — used for
    /// R03 duplicate-send prevention after `Ambiguous`.
    async fn find_by_message_id(&self, message_id: &str) -> Option<String>;
}

/// Submission service.
pub struct SubmissionService {
    drafts: std::sync::Arc<DraftService>,
    rows: Mutex<HashMap<SubmissionId, SubmissionRecord>>,
}

impl SubmissionService {
    /// Construct over a shared draft service.
    pub fn new(drafts: std::sync::Arc<DraftService>) -> Self {
        Self {
            drafts,
            rows: Mutex::new(HashMap::new()),
        }
    }

    /// Enqueue a submission for the given draft. The caller has
    /// already materialized the MIME bytes via
    /// `DraftService::finalize`. Returns the submission id.
    pub fn enqueue(
        &self,
        _account: &AccountId,
        draft: &DraftId,
        mime: &[u8],
    ) -> SubmissionId {
        let id = SubmissionId::from(format!("sub-{}", self.rows.lock().unwrap().len()));
        self.rows.lock().unwrap().insert(
            id.clone(),
            SubmissionRecord {
                id: id.clone(),
                draft: draft.clone(),
                outcome: None,
                attempts: 0,
                mime_size: mime.len() as u64,
            },
        );
        id
    }

    /// Attempt a submission through `sink`. Records the outcome
    /// and transitions the draft state.
    pub async fn attempt(
        &self,
        sink: &dyn SubmissionSink,
        id: &SubmissionId,
        mime: &[u8],
        message_id: &str,
    ) -> Option<SubmissionOutcome> {
        // R03: after an Ambiguous outcome, we must not resend if
        // upstream already has the message.
        let prior = self.rows.lock().unwrap().get(id).cloned()?;
        if matches!(prior.outcome, Some(SubmissionOutcome::Ambiguous { .. })) {
            if let Some(provider_message_id) = sink.find_by_message_id(message_id).await {
                let outcome = SubmissionOutcome::Sent {
                    provider_message_id,
                };
                self.commit(id, outcome.clone());
                return Some(outcome);
            }
        }
        let outcome = sink.send(mime).await;
        self.commit(id, outcome.clone());
        Some(outcome)
    }

    fn commit(&self, id: &SubmissionId, outcome: SubmissionOutcome) {
        let mut g = self.rows.lock().unwrap();
        let rec = g.get_mut(id).expect("row");
        rec.attempts += 1;
        rec.outcome = Some(outcome.clone());
        let next_state = match outcome {
            SubmissionOutcome::Sent { .. } => Some(DraftState::Submitted),
            SubmissionOutcome::Rejected { .. } => Some(DraftState::Failed),
            SubmissionOutcome::Ambiguous { .. } => None, // stays Submitting
        };
        if let Some(s) = next_state {
            self.drafts.mark_terminal(&rec.draft, s);
        }
    }

    /// Snapshot a submission row.
    pub fn snapshot(&self, id: &SubmissionId) -> Option<SubmissionRecord> {
        self.rows.lock().unwrap().get(id).cloned()
    }
}
