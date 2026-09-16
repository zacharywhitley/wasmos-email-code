//! Input-log integrity manager — Phase 5 of the Trust /
//! Integrity / Attestation Component.
//!
//! Maintains an append-only hash chain over input-log entries
//! and exposes the chain root for snapshot and attestation
//! references.  §17.3 lock-in: segmentation by snapshot boundary.
//!
//! The chain model is simple:
//!
//! ```text
//! entry_0 digest = H(SEED || bytes_0)
//! entry_1 digest = H(entry_0_digest || bytes_1)
//! ...
//! entry_N digest = H(entry_{N-1}_digest || bytes_N)
//! ```
//!
//! The last entry's running digest IS the chain root.

use std::collections::HashMap;

use super::canonicalize::{extend_input_log_chain, INPUT_LOG_CHAIN_SEED};
use super::measurement::{InputLogChainEntry, InputLogIntegrityManifest};
use super::types::DigestAlgorithm;

// ----------------------------------------------------------------
// InputLogIntegrityManager
// ----------------------------------------------------------------

/// Tracks per-log integrity chains.  Each log id maps to a chain
/// state that accumulates entries and exposes the current root.
#[derive(Default)]
pub struct InputLogIntegrityManager {
    chains: HashMap<String, ChainState>,
}

struct ChainState {
    machine_id: String,
    entries: Vec<InputLogChainEntry>,
    current_digest: String,
    finalized: bool,
}

impl InputLogIntegrityManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start tracking a new log.  The chain is seeded with the
    /// all-zeros digest.
    pub fn create(&mut self, log_id: &str, machine_id: &str) {
        self.chains.insert(
            log_id.into(),
            ChainState {
                machine_id: machine_id.into(),
                entries: Vec::new(),
                current_digest: INPUT_LOG_CHAIN_SEED.into(),
                finalized: false,
            },
        );
    }

    /// Append an entry's content bytes to the chain.  Returns the
    /// new running digest.
    ///
    /// Fails if the log is finalized or unknown.
    pub fn append(
        &mut self,
        log_id: &str,
        entry_bytes: &[u8],
    ) -> Result<String, InputLogIntegrityError> {
        let state = self.chains.get_mut(log_id).ok_or_else(|| {
            InputLogIntegrityError::UnknownLog {
                log_id: log_id.into(),
            }
        })?;
        if state.finalized {
            return Err(InputLogIntegrityError::AlreadyFinalized {
                log_id: log_id.into(),
            });
        }
        let seq = state.entries.len() as u64;
        let entry = extend_input_log_chain(
            seq,
            &state.current_digest,
            entry_bytes,
        );
        state.current_digest = entry.running_digest.clone();
        state.entries.push(entry);
        Ok(state.current_digest.clone())
    }

    /// Finalize the chain.  No more entries can be appended after
    /// this.  Returns the final chain root.
    pub fn finalize(
        &mut self,
        log_id: &str,
    ) -> Result<String, InputLogIntegrityError> {
        let state = self.chains.get_mut(log_id).ok_or_else(|| {
            InputLogIntegrityError::UnknownLog {
                log_id: log_id.into(),
            }
        })?;
        state.finalized = true;
        Ok(state.current_digest.clone())
    }

    /// Get the current chain root (the running digest after the
    /// last entry, or the seed if no entries have been appended).
    pub fn chain_root(
        &self,
        log_id: &str,
    ) -> Option<&str> {
        self.chains.get(log_id).map(|s| s.current_digest.as_str())
    }

    /// Number of entries in the chain so far.
    pub fn entry_count(&self, log_id: &str) -> Option<u64> {
        self.chains.get(log_id).map(|s| s.entries.len() as u64)
    }

    /// Whether the chain is finalized.
    pub fn is_finalized(&self, log_id: &str) -> Option<bool> {
        self.chains.get(log_id).map(|s| s.finalized)
    }

    /// Build an [`InputLogIntegrityManifest`] for the given log.
    /// Useful for embedding in snapshot attestation reports.
    pub fn build_manifest(
        &self,
        log_id: &str,
    ) -> Option<InputLogIntegrityManifest> {
        let state = self.chains.get(log_id)?;
        Some(InputLogIntegrityManifest {
            log_id: log_id.into(),
            machine_id: state.machine_id.clone(),
            entry_count: state.entries.len() as u64,
            chain_root: state.current_digest.clone(),
            digest_algorithm: DigestAlgorithm::Sha256,
            finalized: state.finalized,
        })
    }

    /// Verify that a chain root matches what we computed.  Used
    /// by the policy engine to check input-log integrity claims
    /// on snapshot restore.
    pub fn verify_root(
        &self,
        log_id: &str,
        expected_root: &str,
    ) -> Result<bool, InputLogIntegrityError> {
        let state = self.chains.get(log_id).ok_or_else(|| {
            InputLogIntegrityError::UnknownLog {
                log_id: log_id.into(),
            }
        })?;
        Ok(state.current_digest == expected_root)
    }

    /// Remove a log's chain state.
    pub fn forget(&mut self, log_id: &str) -> bool {
        self.chains.remove(log_id).is_some()
    }
}

// ----------------------------------------------------------------
// InputLogIntegrityError
// ----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputLogIntegrityError {
    UnknownLog { log_id: String },
    AlreadyFinalized { log_id: String },
}

impl std::fmt::Display for InputLogIntegrityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownLog { log_id } => {
                write!(f, "unknown log '{}'", log_id)
            }
            Self::AlreadyFinalized { log_id } => {
                write!(f, "log '{}' already finalized", log_id)
            }
        }
    }
}

impl std::error::Error for InputLogIntegrityError {}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_and_chain_root_is_seed() {
        let mut mgr = InputLogIntegrityManager::new();
        mgr.create("log-1", "m0");
        assert_eq!(
            mgr.chain_root("log-1"),
            Some(INPUT_LOG_CHAIN_SEED),
        );
        assert_eq!(mgr.entry_count("log-1"), Some(0));
    }

    #[test]
    fn append_advances_chain_root() {
        let mut mgr = InputLogIntegrityManager::new();
        mgr.create("log-1", "m0");
        let root_0 = mgr.chain_root("log-1").unwrap().to_string();
        let root_1 = mgr.append("log-1", b"event-0").unwrap();
        assert_ne!(root_0, root_1);
        assert_eq!(mgr.chain_root("log-1").unwrap(), root_1);
        assert_eq!(mgr.entry_count("log-1"), Some(1));
    }

    #[test]
    fn append_is_deterministic() {
        let mut a = InputLogIntegrityManager::new();
        a.create("log", "m0");
        a.append("log", b"ev-0").unwrap();
        a.append("log", b"ev-1").unwrap();

        let mut b = InputLogIntegrityManager::new();
        b.create("log", "m0");
        b.append("log", b"ev-0").unwrap();
        b.append("log", b"ev-1").unwrap();

        assert_eq!(a.chain_root("log"), b.chain_root("log"));
    }

    #[test]
    fn different_content_diverges() {
        let mut a = InputLogIntegrityManager::new();
        a.create("log", "m0");
        a.append("log", b"ev-X").unwrap();

        let mut b = InputLogIntegrityManager::new();
        b.create("log", "m0");
        b.append("log", b"ev-Y").unwrap();

        assert_ne!(a.chain_root("log"), b.chain_root("log"));
    }

    #[test]
    fn finalize_prevents_further_appends() {
        let mut mgr = InputLogIntegrityManager::new();
        mgr.create("log-1", "m0");
        mgr.append("log-1", b"ev-0").unwrap();
        let root = mgr.finalize("log-1").unwrap();
        assert_eq!(mgr.chain_root("log-1").unwrap(), root);
        assert!(mgr.is_finalized("log-1").unwrap());

        let err = mgr.append("log-1", b"ev-1").unwrap_err();
        assert!(matches!(
            err,
            InputLogIntegrityError::AlreadyFinalized { .. }
        ));
    }

    #[test]
    fn append_unknown_log_fails() {
        let mut mgr = InputLogIntegrityManager::new();
        let err = mgr.append("ghost", b"ev").unwrap_err();
        assert!(matches!(
            err,
            InputLogIntegrityError::UnknownLog { .. }
        ));
    }

    #[test]
    fn build_manifest_captures_state() {
        let mut mgr = InputLogIntegrityManager::new();
        mgr.create("log-1", "m0");
        mgr.append("log-1", b"ev-0").unwrap();
        mgr.append("log-1", b"ev-1").unwrap();
        mgr.finalize("log-1").unwrap();

        let manifest = mgr.build_manifest("log-1").unwrap();
        assert_eq!(manifest.log_id, "log-1");
        assert_eq!(manifest.machine_id, "m0");
        assert_eq!(manifest.entry_count, 2);
        assert!(manifest.finalized);
        assert!(manifest.chain_root.starts_with("sha256:"));
    }

    #[test]
    fn verify_root_matches() {
        let mut mgr = InputLogIntegrityManager::new();
        mgr.create("log-1", "m0");
        let root = mgr.append("log-1", b"ev-0").unwrap();
        assert!(mgr.verify_root("log-1", &root).unwrap());
        assert!(!mgr.verify_root("log-1", "sha256:wrong").unwrap());
    }

    #[test]
    fn forget_removes_chain() {
        let mut mgr = InputLogIntegrityManager::new();
        mgr.create("log-1", "m0");
        assert!(mgr.forget("log-1"));
        assert!(mgr.chain_root("log-1").is_none());
        assert!(!mgr.forget("log-1"));
    }

    #[test]
    fn build_manifest_returns_none_for_unknown() {
        let mgr = InputLogIntegrityManager::new();
        assert!(mgr.build_manifest("ghost").is_none());
    }

    #[test]
    fn manifest_json_roundtrip() {
        let mut mgr = InputLogIntegrityManager::new();
        mgr.create("log-1", "m0");
        mgr.append("log-1", b"ev-0").unwrap();
        let manifest = mgr.build_manifest("log-1").unwrap();
        let json = serde_json::to_string(&manifest).unwrap();
        let parsed: InputLogIntegrityManifest =
            serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, manifest);
    }
}
