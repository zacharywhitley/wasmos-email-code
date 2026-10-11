//! Inputs: [`State`], [`Candidate`], [`Question`], [`ScoreLevel`].
//!
//! The design memo (§3, §4) fixes generic terminology
//! internally — `judge` and `Judge` in Cognition-side code,
//! never `noul`.  The Jev compatibility adapter maps
//! `judge ↔ noul` at the outer boundary; the core stays
//! neutral.

/// The evidence / context the model reasons over for a
/// decision.
///
/// Text is by far the common case (chat transcript, ticket
/// body, retrieved documents concatenated).  `Texts` carries
/// a list without forcing the caller to pick a separator.
/// `Json` marks the payload as a structured document the
/// backend may pretty-print or template into a prompt.
/// `Bytes` is the escape hatch for backends that ingest raw
/// binary state — kept in the enum so callers don't need to
/// smuggle bytes through a text field.
#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Text(String),
    Texts(Vec<String>),
    Json(String),
    Bytes(Vec<u8>),
}

impl State {
    /// Empty text state — used by tests + trivial callers.
    pub fn empty() -> Self {
        Self::Text(String::new())
    }

    /// True when the state carries no evidence at all.  A
    /// backend may reject such calls with
    /// [`crate::DecisionError::InvalidQuestion`] if it needs
    /// state to answer the question meaningfully.
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Text(s) => s.is_empty(),
            Self::Texts(v) => v.iter().all(|s| s.is_empty()),
            Self::Json(s) => s.is_empty(),
            Self::Bytes(b) => b.is_empty(),
        }
    }
}

impl From<&str> for State {
    fn from(s: &str) -> Self {
        Self::Text(s.to_owned())
    }
}

impl From<String> for State {
    fn from(s: String) -> Self {
        Self::Text(s)
    }
}

/// One alternative in the caller-declared solution space.
///
/// The `id` is what the caller sees back — human-readable
/// tags like `"billing"` are preferred over indices.  The
/// optional `description` is used by the backend's prompt
/// template to disambiguate similar labels; it does NOT
/// affect result identifiers.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Candidate {
    pub id: String,
    pub description: Option<String>,
}

impl Candidate {
    /// Build a bare candidate whose id doubles as its label.
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into(), description: None }
    }

    /// Build a candidate with an explanatory description
    /// (typically shown to the model to distinguish similar
    /// labels).
    pub fn with_description(id: impl Into<String>, desc: impl Into<String>) -> Self {
        Self { id: id.into(), description: Some(desc.into()) }
    }
}

impl<S: Into<String>> From<S> for Candidate {
    fn from(id: S) -> Self {
        Self::new(id)
    }
}

/// A question is instructions + a candidate set.
///
/// Instructions describe what the model should decide —
/// typically a short natural-language question such as
/// `"Which department should handle this ticket?"`.  The
/// candidate set MUST be non-empty; the invariant is
/// enforced by [`Question::new`].
#[derive(Debug, Clone)]
pub struct Question {
    pub instructions: String,
    pub candidates: Vec<Candidate>,
}

impl Question {
    /// Build a question, returning an error if the candidate
    /// list is empty.  Every other invalid-input case
    /// (duplicate ids, too many candidates, etc.) is
    /// enforced at [`crate::DecisionModel::evaluate`] time
    /// per §21's shared error taxonomy.
    pub fn new(
        instructions: impl Into<String>,
        candidates: impl IntoIterator<Item = Candidate>,
    ) -> Result<Self, crate::DecisionError> {
        let candidates: Vec<_> = candidates.into_iter().collect();
        if candidates.is_empty() {
            return Err(crate::DecisionError::InvalidCandidates(
                "candidate list is empty".into(),
            ));
        }
        Ok(Self {
            instructions: instructions.into(),
            candidates,
        })
    }
}

/// One rung on a score scale — the ordered version of
/// [`Candidate`].  Scores project to an expected value
/// `Σ i · P(rung_i)` where `i` is the rung's index in the
/// caller-provided list (§4).
///
/// Rung ids are the caller-facing tags returned in the
/// per-rung distribution; descriptions are what the model
/// sees in its prompt.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ScoreLevel {
    pub id: String,
    pub description: String,
}

impl ScoreLevel {
    pub fn new(id: impl Into<String>, description: impl Into<String>) -> Self {
        Self { id: id.into(), description: description.into() }
    }
}
