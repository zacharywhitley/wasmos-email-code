//! Draft lifecycle service methods (E6-S1).

use std::collections::HashMap;
use std::sync::Mutex;

use wasmos_email_mime::{BuildError, MailBuilderFrontend, MessageSpec, NoopSanitizer};
use wasmos_email_types::{AccountId, DraftId};

use crate::grant::{Authority, Grant, GrantError};

/// Draft record held in memory (durable storage wiring lands with
/// the SQLite `drafts` table + JSON blob for the body).
#[derive(Debug, Clone)]
pub struct DraftRecord {
    /// Local draft id.
    pub id: DraftId,
    /// Which account the draft lives under.
    pub account: AccountId,
    /// The current spec (overwritten on each update).
    pub spec: MessageSpec,
    /// Lifecycle state.
    pub state: DraftState,
}

/// Draft lifecycle state (mirrors `wasmos_email_types::DraftState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftState {
    /// Editing — can be updated.
    Editing,
    /// Submit requested — waiting for submission to finalize.
    Submitting,
    /// Sent successfully.
    Submitted,
    /// Submission failed terminally.
    Failed,
}

/// Why a draft operation failed.
#[derive(Debug, thiserror::Error)]
pub enum DraftError {
    /// Grant check failed.
    #[error("grant: {0}")]
    Grant(#[from] GrantError),
    /// Draft not found.
    #[error("not found")]
    NotFound,
    /// Draft is in a terminal state; no more edits allowed.
    #[error("terminal: {0:?}")]
    Terminal(DraftState),
    /// Build error.
    #[error("build: {0}")]
    Build(#[from] BuildError),
}

/// Draft service.
#[derive(Default)]
pub struct DraftService {
    drafts: Mutex<HashMap<DraftId, DraftRecord>>,
}

impl DraftService {
    /// Empty.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a new draft. Requires `Authority::Send`.
    pub fn create(
        &self,
        grant: &Grant,
        account: &AccountId,
        spec: MessageSpec,
    ) -> Result<DraftId, DraftError> {
        grant.check(Authority::Send, account)?;
        let id = DraftId::from(format!("drf-{:08x}", rand_small()));
        let rec = DraftRecord {
            id: id.clone(),
            account: account.clone(),
            spec,
            state: DraftState::Editing,
        };
        self.drafts.lock().unwrap().insert(id.clone(), rec);
        Ok(id)
    }

    /// Update an existing editing draft. Requires `Authority::Send`.
    pub fn update(
        &self,
        grant: &Grant,
        account: &AccountId,
        id: &DraftId,
        spec: MessageSpec,
    ) -> Result<(), DraftError> {
        grant.check(Authority::Send, account)?;
        let mut g = self.drafts.lock().unwrap();
        let rec = g.get_mut(id).ok_or(DraftError::NotFound)?;
        if !matches!(rec.state, DraftState::Editing) {
            return Err(DraftError::Terminal(rec.state));
        }
        rec.spec = spec;
        Ok(())
    }

    /// Discard a draft. Requires `Authority::Send`.
    pub fn discard(
        &self,
        grant: &Grant,
        account: &AccountId,
        id: &DraftId,
    ) -> Result<(), DraftError> {
        grant.check(Authority::Send, account)?;
        self.drafts.lock().unwrap().remove(id);
        Ok(())
    }

    /// Finalize a draft to its RFC 5322 bytes. Requires
    /// `Authority::Send`. Moves state to `Submitting`.
    pub fn finalize(
        &self,
        grant: &Grant,
        account: &AccountId,
        id: &DraftId,
    ) -> Result<Vec<u8>, DraftError> {
        grant.check(Authority::Send, account)?;
        let mut g = self.drafts.lock().unwrap();
        let rec = g.get_mut(id).ok_or(DraftError::NotFound)?;
        if !matches!(rec.state, DraftState::Editing) {
            return Err(DraftError::Terminal(rec.state));
        }
        let bytes = MailBuilderFrontend::new().try_build(&rec.spec, &NoopSanitizer)?;
        rec.state = DraftState::Submitting;
        Ok(bytes)
    }

    /// Mark the draft terminal. Called by the submission subsystem
    /// once the outcome is known.
    pub fn mark_terminal(&self, id: &DraftId, state: DraftState) {
        if let Some(rec) = self.drafts.lock().unwrap().get_mut(id) {
            rec.state = state;
        }
    }

    /// Read the current state of a draft.
    pub fn state(&self, id: &DraftId) -> Option<DraftState> {
        self.drafts.lock().unwrap().get(id).map(|r| r.state)
    }
}

fn rand_small() -> u32 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u32)
        .unwrap_or(0)
}
