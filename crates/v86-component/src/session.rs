//! W1.1 — Session model and runtime control plane.
//!
//! A session is the operational wrapper around a workload execution:
//! it binds a workload contract to a specific restore instance and
//! provides lifecycle control (create/start/terminate/reset).
//!
//! Sessions are the unit of operation — not snapshots, not workloads.
//! A snapshot is an artifact. A workload is a contract. A session is
//! an execution.

use std::collections::BTreeMap;

// ----------------------------------------------------------------
// Session identity
// ----------------------------------------------------------------

/// Generate a unique session ID.
pub fn generate_session_id(workload_name: &str) -> String {
    // Deterministic-ish: workload name + timestamp-like sequence.
    // In WASI we don't have high-res monotonic clocks reliably,
    // so use a counter + random suffix via blake3 of available state.
    let seed = format!(
        "{}:{}:{}",
        workload_name,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0),
        SESSION_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    );
    let hash = blake3::hash(seed.as_bytes());
    format!("ses-{}", &hash.to_hex()[..12])
}

static SESSION_COUNTER: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

// ----------------------------------------------------------------
// Session state machine
// ----------------------------------------------------------------

/// Session lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SessionState {
    /// Session created, workload admitted, not yet running.
    Created,
    /// Guest is executing.
    Running,
    /// Guest is paused (HLT or explicit pause).
    Paused,
    /// Session terminated (guest exited or operator stopped).
    Terminated,
}

impl SessionState {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Terminated => "terminated",
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self, Self::Running | Self::Paused)
    }
}

// ----------------------------------------------------------------
// Session
// ----------------------------------------------------------------

/// A session — the operational wrapper around a workload execution.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Session {
    /// Unique session identifier.
    pub id: String,

    /// Current lifecycle state.
    pub state: SessionState,

    // ---- Workload binding ----

    /// Name of the bound workload.
    pub workload_name: String,

    /// Version of the workload contract.
    pub workload_version: String,

    /// Contract digest (canonical hash of workload manifest).
    pub contract_digest: String,

    // ---- Artifact binding ----

    /// Snapshot reference used for restore.
    pub snapshot_ref: String,

    /// Artifact identity digest.
    pub artifact_identity: String,

    /// Snapshot directory path.
    pub snapshot_dir: String,

    // ---- Storage topology ----

    /// Attached volumes and their modes.
    #[serde(default)]
    pub storage: crate::volume::StorageTopology,

    // ---- Lifecycle metadata ----

    /// When the session was created.
    pub created_at: String,

    /// When the session was last started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,

    /// When the session was terminated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminated_at: Option<String>,

    /// How many times this session has been reset.
    pub reset_count: u32,

    /// Total run-loop cycles executed.
    pub total_cycles: u64,

    // ---- Policy ----

    /// Restore policy mode used.
    pub restore_policy: String,

    /// Whether the session was admitted with a workload contract.
    pub workload_admitted: bool,

    /// Whether the snapshot was signed.
    pub signed: bool,

    /// Signer ID if signed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer_id: Option<String>,

    // ---- Operator metadata ----

    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

impl Session {
    /// Create a new session bound to a workload.
    pub fn create(
        workload_name: &str,
        workload_version: &str,
        contract_digest: &str,
        snapshot_ref: &str,
        artifact_identity: &str,
        snapshot_dir: &str,
        restore_policy: &str,
        workload_admitted: bool,
        signed: bool,
        signer_id: Option<&str>,
    ) -> Self {
        let id = generate_session_id(workload_name);
        let now = timestamp_now();
        Self {
            id,
            state: SessionState::Created,
            workload_name: workload_name.into(),
            workload_version: workload_version.into(),
            contract_digest: contract_digest.into(),
            snapshot_ref: snapshot_ref.into(),
            artifact_identity: artifact_identity.into(),
            snapshot_dir: snapshot_dir.into(),
            storage: crate::volume::StorageTopology::default(),
            created_at: now,
            started_at: None,
            terminated_at: None,
            reset_count: 0,
            total_cycles: 0,
            restore_policy: restore_policy.into(),
            workload_admitted,
            signed,
            signer_id: signer_id.map(String::from),
            metadata: BTreeMap::new(),
        }
    }

    /// Transition to Running.
    pub fn start(&mut self) -> Result<(), String> {
        match self.state {
            SessionState::Created | SessionState::Paused => {
                self.state = SessionState::Running;
                self.started_at = Some(timestamp_now());
                Ok(())
            }
            SessionState::Running => Err("session already running".into()),
            SessionState::Terminated => Err("session terminated, use reset".into()),
        }
    }

    /// Transition to Terminated.
    pub fn terminate(&mut self) {
        self.state = SessionState::Terminated;
        self.terminated_at = Some(timestamp_now());
    }

    /// Record cycles executed.
    pub fn record_cycles(&mut self, cycles: u64) {
        self.total_cycles += cycles;
    }

    /// Print session summary.
    pub fn report(&self) {
        eprintln!("v86 session: {} [{}]", self.id, self.state.name());
        eprintln!("  workload:  {} v{}", self.workload_name, self.workload_version);
        eprintln!("  contract:  {}", &self.contract_digest[..40.min(self.contract_digest.len())]);
        eprintln!("  snapshot:  {}", self.snapshot_ref);
        eprintln!("  identity:  {}", &self.artifact_identity[..40.min(self.artifact_identity.len())]);
        eprintln!("  policy:    {}", self.restore_policy);
        eprintln!("  admitted:  {}", self.workload_admitted);
        if self.signed {
            eprintln!("  signed:    {} ({})", self.signed, self.signer_id.as_deref().unwrap_or("unknown"));
        }
        eprintln!("  resets:    {}", self.reset_count);
        eprintln!("  cycles:    {}", self.total_cycles);
        eprintln!("  created:   {}", self.created_at);
        if let Some(ref t) = self.started_at {
            eprintln!("  started:   {}", t);
        }
        if let Some(ref t) = self.terminated_at {
            eprintln!("  ended:     {}", t);
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ----------------------------------------------------------------
// Session registry
// ----------------------------------------------------------------

/// In-memory session registry. Persists to disk on mutation.
pub struct SessionRegistry {
    sessions: BTreeMap<String, Session>,
    path: std::path::PathBuf,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct SessionStore {
    sessions: BTreeMap<String, Session>,
}

impl SessionRegistry {
    /// Open or create a session registry.
    pub fn open(path: &std::path::Path) -> Self {
        let store: SessionStore = std::fs::read_to_string(path)
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        Self {
            sessions: store.sessions,
            path: path.to_path_buf(),
        }
    }

    /// Default registry path.
    pub fn default_path() -> std::path::PathBuf {
        std::path::PathBuf::from("/tmp/.wasmmachine/sessions.json")
    }

    /// Register a new session.
    pub fn register(&mut self, session: Session) {
        self.sessions.insert(session.id.clone(), session);
        self.save();
    }

    /// Get a session by ID.
    pub fn get(&self, id: &str) -> Option<&Session> {
        self.sessions.get(id)
    }

    /// Get a mutable session by ID.
    pub fn get_mut(&mut self, id: &str) -> Option<&mut Session> {
        self.sessions.get_mut(id)
    }

    /// List all sessions.
    pub fn list(&self) -> Vec<&Session> {
        self.sessions.values().collect()
    }

    /// List active sessions.
    pub fn active(&self) -> Vec<&Session> {
        self.sessions.values()
            .filter(|s| s.state.is_active())
            .collect()
    }

    /// Remove terminated sessions older than the given count.
    pub fn prune(&mut self, keep: usize) {
        let mut terminated: Vec<String> = self.sessions.iter()
            .filter(|(_, s)| s.state == SessionState::Terminated)
            .map(|(id, _)| id.clone())
            .collect();
        terminated.sort();
        if terminated.len() > keep {
            for id in &terminated[..terminated.len() - keep] {
                self.sessions.remove(id);
            }
            self.save();
        }
    }

    fn save(&self) {
        let store = SessionStore {
            sessions: self.sessions.clone(),
        };
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let json = serde_json::to_string_pretty(&store).unwrap_or_default();
        let _ = std::fs::write(&self.path, json);
    }
}

// ----------------------------------------------------------------
// Reset
// ----------------------------------------------------------------

/// Reset descriptor — captures what's needed to restore the
/// session to its original state.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResetDescriptor {
    /// Original snapshot directory.
    pub snapshot_dir: String,
    /// Original snapshot reference.
    pub snapshot_ref: String,
    /// Machine ID within the snapshot dir.
    pub machine_id: String,
    /// Snapshot ID within the machine dir.
    pub snapshot_id: String,
}

// ----------------------------------------------------------------
// Helpers
// ----------------------------------------------------------------

fn timestamp_now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| format!("{}ms", d.as_millis()))
        .unwrap_or_else(|_| "unknown".into())
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_id_is_unique() {
        let id1 = generate_session_id("test");
        let id2 = generate_session_id("test");
        assert_ne!(id1, id2);
        assert!(id1.starts_with("ses-"));
    }

    #[test]
    fn session_lifecycle_transitions() {
        let mut s = Session::create(
            "dev-shell", "1.0.0", "blake3:contract", "dev-shell",
            "blake3:identity", "/snap", "strict", true, false, None,
        );
        assert_eq!(s.state, SessionState::Created);

        s.start().unwrap();
        assert_eq!(s.state, SessionState::Running);

        // Can't start twice.
        assert!(s.start().is_err());

        s.terminate();
        assert_eq!(s.state, SessionState::Terminated);

        // Can't start after terminate.
        assert!(s.start().is_err());
    }

    #[test]
    fn session_records_cycles() {
        let mut s = Session::create(
            "test", "1.0.0", "blake3:c", "ref",
            "blake3:id", "/snap", "strict", true, false, None,
        );
        s.record_cycles(1000);
        s.record_cycles(500);
        assert_eq!(s.total_cycles, 1500);
    }

    #[test]
    fn session_json_roundtrip() {
        let s = Session::create(
            "dev-shell", "1.0.0", "blake3:contract", "dev-shell",
            "blake3:identity", "/snap", "strict", true, true, Some("operator"),
        );
        let json = s.to_json();
        let parsed: Session = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.workload_name, "dev-shell");
        assert_eq!(parsed.signer_id, Some("operator".into()));
    }

    #[test]
    fn registry_register_and_list() {
        let tmp = std::env::temp_dir().join("v86-test-sessions.json");
        let _ = std::fs::remove_file(&tmp);

        let mut reg = SessionRegistry::open(&tmp);
        assert!(reg.list().is_empty());

        let s = Session::create(
            "test", "1.0.0", "blake3:c", "ref",
            "blake3:id", "/snap", "strict", true, false, None,
        );
        let id = s.id.clone();
        reg.register(s);

        assert_eq!(reg.list().len(), 1);
        assert!(reg.get(&id).is_some());

        // Reload from disk.
        let reg2 = SessionRegistry::open(&tmp);
        assert_eq!(reg2.list().len(), 1);

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn registry_prune_keeps_recent() {
        let tmp = std::env::temp_dir().join("v86-test-prune.json");
        let _ = std::fs::remove_file(&tmp);

        let mut reg = SessionRegistry::open(&tmp);
        for i in 0..5 {
            let mut s = Session::create(
                &format!("w{}", i), "1.0.0", "blake3:c", "ref",
                "blake3:id", "/snap", "strict", true, false, None,
            );
            s.terminate();
            reg.register(s);
        }
        assert_eq!(reg.list().len(), 5);

        reg.prune(2);
        assert_eq!(reg.list().len(), 2);

        let _ = std::fs::remove_file(&tmp);
    }
}
