//! FC-0032 Phase 3 — authority generations.
//!
//! Every change to authority creates a new [`AuthorityGeneration`].
//! The lifecycle is:
//!
//! ```text
//! current (N, active)
//!    │
//!    │  propose change (add/remove Grant, swap policy)
//!    ▼
//! candidate (N+1, unverified)
//!    │
//!    ├── verify (Phase 4)
//!    │       │
//!    │    verified? ─── no ──▶ reject
//!    │       │
//!    │      yes
//!    ▼
//! commit (atomic)
//!    │
//!    ▼
//! current (N+1, active)
//! ```
//!
//! Components MUST NOT observe an unverified candidate. Only the
//! current committed generation is authoritative. Each generation
//! records:
//!
//! - a monotonic [`GenerationId`] (u64);
//! - the immediate predecessor's id, so a chain can be walked;
//! - the [`AuthoritySet`] the generation captures;
//! - the `authority_hash` (from the set) and `policy_hash`
//!   (from the policy the generation was derived under);
//! - the [`VerificationStatus`] (unverified / verified /
//!   rejected) with a solver-independent verification-hash slot
//!   so Phase 4's `VerificationEvidence` can plug in without
//!   changing the store shape;
//! - a POSIX-seconds timestamp of when the generation was
//!   created.

#![deny(missing_docs)]

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

use security_model_authority::AuthoritySet;

// `policy_hash` on AuthorityGeneration carries a hex-encoded
// PolicyId. Kept as `Option<String>` on the wire so the store
// remains policy-crate-agnostic; the caller stamps the value
// they get from `PolicyId::to_string()`.
#[allow(unused_imports)]
use security_model_policy::PolicyId;

/// Monotonic generation number. `0` is reserved for the initial
/// empty generation a fresh store creates; every commit advances
/// by exactly one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GenerationId(pub u64);

impl std::fmt::Display for GenerationId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "gen-{}", self.0)
    }
}

impl GenerationId {
    /// The generation immediately before this one, or `None` for
    /// generation zero.
    pub fn previous(self) -> Option<GenerationId> {
        if self.0 == 0 {
            None
        } else {
            Some(GenerationId(self.0 - 1))
        }
    }

    /// The next generation number after this one.
    pub fn next(self) -> GenerationId {
        GenerationId(self.0 + 1)
    }
}

/// Verification status of a generation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum VerificationStatus {
    /// The generation has not been verified. Callers MUST NOT
    /// observe an unverified generation as authoritative
    /// (FC-0032 §17); it is only a candidate.
    Unverified,
    /// The generation was verified. `verification_hash` is a
    /// content-addressed identifier for the specific
    /// verification evidence (Phase 4 stamps this from its
    /// solver-result hash). Kept opaque here so Phase 4 can
    /// evolve the evidence shape without touching the store.
    Verified {
        /// Hex-encoded content-addressed evidence identifier.
        verification_hash: String,
    },
    /// The generation was verified and rejected. `reason` is
    /// operator-readable.
    Rejected {
        /// Verifier's diagnostic.
        reason: String,
    },
}

/// A single authority generation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorityGeneration {
    /// The generation's id.
    pub id: GenerationId,
    /// The predecessor's id. `None` on generation zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<GenerationId>,
    /// The authority the generation captures.
    pub authority: AuthoritySet,
    /// SHA-256 of `authority` (`AuthoritySet::authority_hash`).
    /// Kept as hex for serialisation convenience — the caller
    /// hashes at commit time.
    pub authority_hash: String,
    /// The policy the generation was derived from. `None` when
    /// the generation carries authority not derived from a
    /// policy (e.g. direct-grant admin path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_hash: Option<String>,
    /// Verification status.
    pub verification: VerificationStatus,
    /// POSIX-seconds wall clock at creation.
    pub created_at: i64,
}

impl AuthorityGeneration {
    /// True iff this generation has been verified (successfully
    /// or with a rejection — either way, it has been evaluated).
    pub fn is_evaluated(&self) -> bool {
        !matches!(self.verification, VerificationStatus::Unverified)
    }

    /// True iff this generation is safe to observe as
    /// authoritative — verified without rejection.
    pub fn is_observable(&self) -> bool {
        matches!(self.verification, VerificationStatus::Verified { .. })
    }
}

/// Errors surfaced by [`GenerationStore`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum GenerationError {
    /// No generation with the requested id.
    #[error("no generation {0}")]
    NotFound(GenerationId),
    /// A commit was attempted on a generation that was already
    /// evaluated. Verification is monotonic — once verified or
    /// rejected, a generation cannot be re-verified.
    #[error("generation {0} already evaluated")]
    AlreadyEvaluated(GenerationId),
    /// A commit tried to activate a generation whose predecessor
    /// is not the current live generation. Prevents skipping
    /// forward past unverified intermediates.
    #[error("cannot activate {target}: predecessor {expected} is not the current live generation ({actual})")]
    OutOfOrder {
        /// The generation the caller tried to activate.
        target: GenerationId,
        /// The predecessor id the target's `previous` field named.
        expected: GenerationId,
        /// The current live generation's id.
        actual: GenerationId,
    },
    /// A commit tried to activate a generation that hasn't been
    /// verified.
    #[error("cannot activate {0}: not verified")]
    NotVerified(GenerationId),
    /// The candidate proposal's `authority_hash` didn't match
    /// SHA-256(authority) — the caller stamped an inconsistent
    /// hash.
    #[error("candidate {id} has authority_hash mismatch (expected {expected}, got {found})")]
    AuthorityHashMismatch {
        /// Candidate id.
        id: GenerationId,
        /// The hash the caller stamped.
        found: String,
        /// The hash computed at ingest.
        expected: String,
    },
}

/// The abstract generation store.
pub trait GenerationStore: Send + Sync {
    /// The currently-live (verified + activated) generation.
    fn current(&self) -> AuthorityGeneration;

    /// All generations in ascending id order.
    fn all(&self) -> Vec<AuthorityGeneration>;

    /// Fetch a generation by id.
    fn get(&self, id: GenerationId) -> Result<AuthorityGeneration, GenerationError>;

    /// Propose a new candidate generation on top of the current
    /// live one. Returns the assigned [`GenerationId`]. The
    /// candidate is stored with `VerificationStatus::Unverified`.
    /// A caller who supplies a `policy_hash` records the policy
    /// the candidate was derived from — the same value ends up
    /// on every verification-cache lookup keyed by this generation.
    fn propose(
        &self,
        authority: AuthoritySet,
        policy_hash: Option<String>,
        now: i64,
    ) -> Result<GenerationId, GenerationError>;

    /// Record a verification outcome against a candidate.
    fn record_verification(
        &self,
        id: GenerationId,
        status: VerificationStatus,
    ) -> Result<(), GenerationError>;

    /// Atomically activate the candidate identified by `id`,
    /// advancing the current live generation. Fails when the
    /// candidate is not verified, is out of order, or is
    /// already-evaluated as `Rejected`.
    fn commit(&self, id: GenerationId) -> Result<(), GenerationError>;
}

/// An in-memory reference [`GenerationStore`]. Genesis
/// generation (id 0) is created empty on construction and
/// automatically marked verified — it's the anchoring root that
/// callers propose on top of.
#[derive(Debug, Clone)]
pub struct MemoryGenerationStore {
    inner: Arc<RwLock<Inner>>,
}

#[derive(Debug)]
struct Inner {
    entries: BTreeMap<GenerationId, AuthorityGeneration>,
    current: GenerationId,
}

impl Default for MemoryGenerationStore {
    fn default() -> Self {
        let genesis = AuthorityGeneration {
            id: GenerationId(0),
            previous: None,
            authority: AuthoritySet::new(),
            authority_hash: hex::encode(AuthoritySet::new().authority_hash()),
            policy_hash: None,
            verification: VerificationStatus::Verified {
                verification_hash: "genesis".into(),
            },
            created_at: 0,
        };
        let mut entries = BTreeMap::new();
        entries.insert(GenerationId(0), genesis);
        Self {
            inner: Arc::new(RwLock::new(Inner {
                entries,
                current: GenerationId(0),
            })),
        }
    }
}

impl MemoryGenerationStore {
    /// Construct a fresh store with only the genesis generation.
    pub fn new() -> Self {
        Self::default()
    }
}

impl GenerationStore for MemoryGenerationStore {
    fn current(&self) -> AuthorityGeneration {
        let inner = self.inner.read().expect("poisoned");
        inner
            .entries
            .get(&inner.current)
            .cloned()
            .expect("current always present")
    }

    fn all(&self) -> Vec<AuthorityGeneration> {
        let inner = self.inner.read().expect("poisoned");
        inner.entries.values().cloned().collect()
    }

    fn get(&self, id: GenerationId) -> Result<AuthorityGeneration, GenerationError> {
        let inner = self.inner.read().expect("poisoned");
        inner
            .entries
            .get(&id)
            .cloned()
            .ok_or(GenerationError::NotFound(id))
    }

    fn propose(
        &self,
        authority: AuthoritySet,
        policy_hash: Option<String>,
        now: i64,
    ) -> Result<GenerationId, GenerationError> {
        let mut inner = self.inner.write().expect("poisoned");
        // Every proposal is a child of the CURRENT live generation
        // — that's the ordering invariant `commit` enforces. But
        // the assigned id is monotonic across every in-flight
        // candidate so two concurrent proposers get distinct ids
        // even before either commits. If both propose from the
        // same current, the one that commits second trips
        // `OutOfOrder` — the store never conflates the two
        // candidates.
        let previous = inner.current;
        let id = inner
            .entries
            .keys()
            .rev()
            .next()
            .map(|highest| highest.next())
            .unwrap_or(GenerationId(0));
        let authority_hash = hex::encode(authority.authority_hash());
        let entry = AuthorityGeneration {
            id,
            previous: Some(previous),
            authority,
            authority_hash,
            policy_hash,
            verification: VerificationStatus::Unverified,
            created_at: now,
        };
        inner.entries.insert(id, entry);
        Ok(id)
    }

    fn record_verification(
        &self,
        id: GenerationId,
        status: VerificationStatus,
    ) -> Result<(), GenerationError> {
        let mut inner = self.inner.write().expect("poisoned");
        let entry = inner
            .entries
            .get_mut(&id)
            .ok_or(GenerationError::NotFound(id))?;
        if entry.is_evaluated() {
            return Err(GenerationError::AlreadyEvaluated(id));
        }
        entry.verification = status;
        Ok(())
    }

    fn commit(&self, id: GenerationId) -> Result<(), GenerationError> {
        let mut inner = self.inner.write().expect("poisoned");
        let entry = inner.entries.get(&id).ok_or(GenerationError::NotFound(id))?;
        // Hash consistency check — a caller-supplied authority
        // set that no longer matches its stamped hash is a bug.
        let recomputed = hex::encode(entry.authority.authority_hash());
        if recomputed != entry.authority_hash {
            return Err(GenerationError::AuthorityHashMismatch {
                id,
                found: entry.authority_hash.clone(),
                expected: recomputed,
            });
        }
        if !entry.is_observable() {
            return Err(GenerationError::NotVerified(id));
        }
        // Predecessor must be the current live generation.
        let expected = entry.previous.ok_or(GenerationError::OutOfOrder {
            target: id,
            expected: GenerationId(0),
            actual: inner.current,
        })?;
        if expected != inner.current {
            return Err(GenerationError::OutOfOrder {
                target: id,
                expected,
                actual: inner.current,
            });
        }
        inner.current = id;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
