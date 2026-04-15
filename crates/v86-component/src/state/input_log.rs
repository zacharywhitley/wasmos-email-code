//! External input log capture — Phase 4 of the State / Snapshot
//! / Replay Component.
//!
//! An [`InputLog`] records the nondeterministic inputs a running
//! machine consumed over a specific interval: network frames,
//! console bytes, wall-clock readings, random bytes, host-injected
//! interrupts.  When paired with a runtime snapshot captured at
//! the end of that interval, the input log is what makes replay
//! meaningful — the guest executes the same code against the
//! same inputs and reaches the same state.
//!
//! ## Position relative to snapshots
//!
//! Per §11.2 input logs are **separate** from core runtime
//! snapshots.  A snapshot's [`super::StateManifest::input_log_refs`]
//! holds zero or more log ids that the state module's caller must
//! supply at restore time.  Whether a snapshot is
//! [`super::ReplayEligibility::ReplayableWithInputLog`] or
//! [`super::ReplayEligibility::CheckpointOnly`] depends on whether
//! any input log is attached.
//!
//! ## Phase 4 scope
//!
//!   * [`InputLogManager`] — in-memory store with append-only
//!     semantics and a `finalize` step that freezes the log.
//!   * Convenience recorders for the common input kinds
//!     (network frame, console bytes, wall-clock, interrupt).
//!   * Snapshot integration so a paused-runtime capture that
//!     names an existing log id gets its
//!     [`super::ReplayEligibility`] auto-upgraded.
//!
//! Actually **populating** a log from a running machine requires
//! hooks in the dispatch router, network bridge, UART, and RTC
//! modules that don't exist yet.  Phase 4 ships the schema and
//! the capture API; wiring the live host-side observers is a
//! follow-up.
//!
//! ## What Phase 4 does NOT do
//!
//!   * Claim [`super::ReplayEligibility::DeterministicReplayable`].
//!     Per §19.3 that remains reserved — we never issue it in v1.
//!   * Serialize logs to persistent storage.  Phase 5+.
//!   * Validate that a log's source list is sufficient for a
//!     specific machine's device roster.  That's a compatibility
//!     check Phase 5 will add.

use std::collections::HashMap;

// ----------------------------------------------------------------
// InputSourceKind
// ----------------------------------------------------------------

/// Category of external input recorded in a log entry.  §11.1
/// lists five canonical sources; the `Custom` variant is the
/// escape hatch for device-specific extensions that land in
/// future phases without breaking the core schema.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum InputSourceKind {
    /// Network receive — e.g. a frame pushed to the NIC's RX ring.
    NetworkReceive,
    /// Console input — bytes / keystrokes from UART, PS/2, etc.
    ConsoleInput,
    /// Wall-clock reading — a monotonic-ms value the guest got
    /// from a time source that isn't driven by virtual ticks.
    WallClock,
    /// Random byte source — output from a hardware RNG, /dev/random
    /// fallback, etc.
    Random,
    /// Host-injected interrupt — a control-plane `inject_interrupt`
    /// that came from outside guest execution.
    HostInterrupt,
    /// Custom device-specific input; the entry's `source_id` and
    /// free-form `Custom` payload carry the meaning.
    Custom,
}

impl InputSourceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            InputSourceKind::NetworkReceive => "network-receive",
            InputSourceKind::ConsoleInput => "console-input",
            InputSourceKind::WallClock => "wall-clock",
            InputSourceKind::Random => "random",
            InputSourceKind::HostInterrupt => "host-interrupt",
            InputSourceKind::Custom => "custom",
        }
    }
}

impl std::fmt::Display for InputSourceKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// InputSource
// ----------------------------------------------------------------

/// Declaration of an input-producing source this log intends to
/// cover.  Optional but useful for compatibility cross-checks at
/// replay time — the state layer can verify every source the
/// machine might ask for is covered by the log.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct InputSource {
    /// Device / component id this source belongs to
    /// (e.g. `"ne2k-pci-0"`, `"uart-com1"`, `"rtc"`).
    pub source_id: String,
    pub source_kind: InputSourceKind,
    /// Whether this source would be deterministic even without
    /// capture (e.g. a seeded PRNG is; wall-clock isn't).  Used
    /// by the comparison engine to explain why a replay might
    /// drift.
    pub deterministic_by_default: bool,
}

impl InputSource {
    pub fn new(
        source_id: impl Into<String>,
        source_kind: InputSourceKind,
        deterministic_by_default: bool,
    ) -> Self {
        Self {
            source_id: source_id.into(),
            source_kind,
            deterministic_by_default,
        }
    }
}

// ----------------------------------------------------------------
// InputPayload
// ----------------------------------------------------------------

/// The actual captured data for one log entry.  Typed so the
/// replay driver can dispatch on the variant without parsing a
/// free-form blob.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum InputPayload {
    /// Raw bytes — network frame, console byte stream, random
    /// byte sequence.  Length defined by the source.
    Bytes(Vec<u8>),
    /// Single numeric reading — wall-clock ms, random u64.
    Scalar(u64),
    /// Host-injected interrupt on the given IRQ line.
    Interrupt { irq: u8 },
    /// Free-form custom payload for device-specific extensions.
    Custom { kind: String, body: Vec<u8> },
}

impl InputPayload {
    /// Best-effort size-in-bytes hint for the comparison engine.
    /// Opaque custom payloads count only the body length; scalar
    /// and interrupt payloads count 8 / 1 bytes respectively.
    pub fn approximate_size(&self) -> usize {
        match self {
            InputPayload::Bytes(b) => b.len(),
            InputPayload::Scalar(_) => 8,
            InputPayload::Interrupt { .. } => 1,
            InputPayload::Custom { body, .. } => body.len(),
        }
    }
}

// ----------------------------------------------------------------
// InputEntry
// ----------------------------------------------------------------

/// One recorded input event.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct InputEntry {
    /// Cumulative guest-instruction-step count at the moment
    /// the input was delivered.  Determinism-friendly timestamp
    /// independent of wall clock — replay uses it to step the
    /// backend forward until the correct moment before
    /// delivering the payload.
    pub at_step: u64,
    pub source_kind: InputSourceKind,
    /// Id of the specific source (e.g. `"ne2k-pci-0"`).
    pub source_id: String,
    pub payload: InputPayload,
}

impl InputEntry {
    pub fn new(
        at_step: u64,
        source_kind: InputSourceKind,
        source_id: impl Into<String>,
        payload: InputPayload,
    ) -> Self {
        Self {
            at_step,
            source_kind,
            source_id: source_id.into(),
            payload,
        }
    }
}

// ----------------------------------------------------------------
// InputLog
// ----------------------------------------------------------------

/// A recording of external inputs for one machine over some
/// interval.  See §11.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct InputLog {
    pub log_id: String,
    pub machine_id: String,
    /// Logical timestamp at log creation — follows the same
    /// `"logical_version=N"` convention the state manifest uses
    /// so replay tooling can order logs across time.
    pub created_at: String,
    /// Declared sources this log intends to cover.  Set via
    /// [`InputLogManager::declare_source`] at creation time or
    /// on the fly as new sources appear.
    pub sources: Vec<InputSource>,
    /// Entries in insertion order.
    pub entries: Vec<InputEntry>,
    /// Once `true`, further appends fail with
    /// [`InputLogError::AlreadyFinalized`].  Finalization is the
    /// normal handoff point between capture and attach-to-snapshot.
    pub finalized: bool,
}

impl InputLog {
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }

    /// Total `approximate_size` of every entry.  Useful for
    /// storage-cost diagnostics.
    pub fn approximate_total_bytes(&self) -> usize {
        self.entries.iter().map(|e| e.payload.approximate_size()).sum()
    }
}

// ----------------------------------------------------------------
// InputLogError
// ----------------------------------------------------------------

/// Errors produced by [`InputLogManager`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputLogError {
    /// No log with the given id is stored.
    NotFound { log_id: String },
    /// A log with that id already exists.
    AlreadyExists { log_id: String },
    /// Attempting to append to a finalized log.
    AlreadyFinalized { log_id: String },
}

impl std::fmt::Display for InputLogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound { log_id } => {
                write!(f, "input log '{}' not found", log_id)
            }
            Self::AlreadyExists { log_id } => {
                write!(f, "input log '{}' already exists", log_id)
            }
            Self::AlreadyFinalized { log_id } => {
                write!(f, "input log '{}' has been finalized", log_id)
            }
        }
    }
}

impl std::error::Error for InputLogError {}

// ----------------------------------------------------------------
// InputLogManager
// ----------------------------------------------------------------

/// In-memory input log store.  Parallel to
/// [`super::SnapshotManager`] — they share the same
/// machine-id coordinate system but are independent containers
/// per §11.2.
#[derive(Default)]
pub struct InputLogManager {
    logs: HashMap<String, InputLog>,
    next_id: u64,
}

impl InputLogManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.logs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.logs.is_empty()
    }

    pub fn get(&self, log_id: &str) -> Option<&InputLog> {
        self.logs.get(log_id)
    }

    pub fn log_ids(&self) -> impl Iterator<Item = &String> {
        self.logs.keys()
    }

    /// Create a fresh empty log for `machine_id`.  Returns the
    /// generated log id.
    pub fn create(&mut self, machine_id: &str) -> String {
        self.next_id = self.next_id.saturating_add(1);
        let log_id = format!("input-log-{}-{:04}", machine_id, self.next_id);
        let log = InputLog {
            log_id: log_id.clone(),
            machine_id: machine_id.into(),
            created_at: format!("input-log-counter={}", self.next_id),
            sources: Vec::new(),
            entries: Vec::new(),
            finalized: false,
        };
        self.logs.insert(log_id.clone(), log);
        log_id
    }

    /// Declare an input-producing source on an existing log.
    pub fn declare_source(
        &mut self,
        log_id: &str,
        source: InputSource,
    ) -> Result<(), InputLogError> {
        let log = self.get_mut(log_id)?;
        if log.finalized {
            return Err(InputLogError::AlreadyFinalized {
                log_id: log_id.into(),
            });
        }
        log.sources.push(source);
        Ok(())
    }

    /// Append an input entry to a log.  Rejected if the log has
    /// been finalized.
    pub fn append(
        &mut self,
        log_id: &str,
        entry: InputEntry,
    ) -> Result<(), InputLogError> {
        let log = self.get_mut(log_id)?;
        if log.finalized {
            return Err(InputLogError::AlreadyFinalized {
                log_id: log_id.into(),
            });
        }
        log.entries.push(entry);
        Ok(())
    }

    // ---- convenience recorders ------------------------------------

    /// Record a network receive event — the guest NIC saw a frame.
    pub fn record_network_frame(
        &mut self,
        log_id: &str,
        at_step: u64,
        source_id: impl Into<String>,
        frame: Vec<u8>,
    ) -> Result<(), InputLogError> {
        self.append(
            log_id,
            InputEntry::new(
                at_step,
                InputSourceKind::NetworkReceive,
                source_id,
                InputPayload::Bytes(frame),
            ),
        )
    }

    /// Record a console input event — bytes arriving from UART /
    /// PS/2 / host stdin.
    pub fn record_console_bytes(
        &mut self,
        log_id: &str,
        at_step: u64,
        source_id: impl Into<String>,
        bytes: Vec<u8>,
    ) -> Result<(), InputLogError> {
        self.append(
            log_id,
            InputEntry::new(
                at_step,
                InputSourceKind::ConsoleInput,
                source_id,
                InputPayload::Bytes(bytes),
            ),
        )
    }

    /// Record a wall-clock reading delivered to the guest.
    pub fn record_wall_clock(
        &mut self,
        log_id: &str,
        at_step: u64,
        source_id: impl Into<String>,
        ms: u64,
    ) -> Result<(), InputLogError> {
        self.append(
            log_id,
            InputEntry::new(
                at_step,
                InputSourceKind::WallClock,
                source_id,
                InputPayload::Scalar(ms),
            ),
        )
    }

    /// Record a host-injected interrupt.
    pub fn record_host_interrupt(
        &mut self,
        log_id: &str,
        at_step: u64,
        source_id: impl Into<String>,
        irq: u8,
    ) -> Result<(), InputLogError> {
        self.append(
            log_id,
            InputEntry::new(
                at_step,
                InputSourceKind::HostInterrupt,
                source_id,
                InputPayload::Interrupt { irq },
            ),
        )
    }

    /// Freeze the log so further appends fail.  Idempotent —
    /// calling `finalize` on an already-finalized log is a no-op.
    pub fn finalize(&mut self, log_id: &str) -> Result<(), InputLogError> {
        let log = self.get_mut(log_id)?;
        log.finalized = true;
        Ok(())
    }

    /// Remove a log entirely.  Returns `true` if the log was
    /// present.
    pub fn forget(&mut self, log_id: &str) -> bool {
        self.logs.remove(log_id).is_some()
    }

    // ---- internals ---------------------------------------------

    fn get_mut(&mut self, log_id: &str) -> Result<&mut InputLog, InputLogError> {
        self.logs
            .get_mut(log_id)
            .ok_or_else(|| InputLogError::NotFound {
                log_id: log_id.into(),
            })
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // ---- InputPayload ----

    #[test]
    fn payload_approximate_size_for_each_variant() {
        assert_eq!(InputPayload::Bytes(vec![0u8; 100]).approximate_size(), 100);
        assert_eq!(InputPayload::Scalar(42).approximate_size(), 8);
        assert_eq!(InputPayload::Interrupt { irq: 11 }.approximate_size(), 1);
        assert_eq!(
            InputPayload::Custom {
                kind: "whatever".into(),
                body: vec![0u8; 16],
            }
            .approximate_size(),
            16
        );
    }

    #[test]
    fn payload_serde_roundtrip() {
        let p = InputPayload::Bytes(vec![0x12, 0x34, 0x56]);
        let json = serde_json::to_string(&p).unwrap();
        let parsed: InputPayload = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, p);

        let p = InputPayload::Interrupt { irq: 4 };
        let json = serde_json::to_string(&p).unwrap();
        let parsed: InputPayload = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, p);
    }

    // ---- InputSourceKind ----

    #[test]
    fn source_kind_labels_match_spec() {
        assert_eq!(InputSourceKind::NetworkReceive.as_str(), "network-receive");
        assert_eq!(InputSourceKind::ConsoleInput.as_str(), "console-input");
        assert_eq!(InputSourceKind::WallClock.as_str(), "wall-clock");
        assert_eq!(InputSourceKind::Random.as_str(), "random");
        assert_eq!(InputSourceKind::HostInterrupt.as_str(), "host-interrupt");
    }

    // ---- InputLogManager: create / append / get ----

    #[test]
    fn create_log_generates_unique_ids() {
        let mut mgr = InputLogManager::new();
        let a = mgr.create("m0");
        let b = mgr.create("m0");
        assert_ne!(a, b);
        assert_eq!(mgr.len(), 2);
    }

    #[test]
    fn append_adds_entry_in_order() {
        let mut mgr = InputLogManager::new();
        let id = mgr.create("m0");
        mgr.append(
            &id,
            InputEntry::new(
                10,
                InputSourceKind::NetworkReceive,
                "ne2k-pci-0",
                InputPayload::Bytes(vec![0x1, 0x2, 0x3]),
            ),
        )
        .unwrap();
        mgr.append(
            &id,
            InputEntry::new(
                20,
                InputSourceKind::WallClock,
                "rtc",
                InputPayload::Scalar(1234),
            ),
        )
        .unwrap();
        let log = mgr.get(&id).unwrap();
        assert_eq!(log.entries.len(), 2);
        assert_eq!(log.entries[0].at_step, 10);
        assert_eq!(log.entries[1].at_step, 20);
    }

    #[test]
    fn append_unknown_log_returns_not_found() {
        let mut mgr = InputLogManager::new();
        let err = mgr
            .append(
                "ghost",
                InputEntry::new(0, InputSourceKind::Random, "rng", InputPayload::Scalar(0)),
            )
            .unwrap_err();
        assert!(matches!(err, InputLogError::NotFound { .. }));
    }

    // ---- finalize ----

    #[test]
    fn finalize_prevents_further_appends() {
        let mut mgr = InputLogManager::new();
        let id = mgr.create("m0");
        mgr.append(
            &id,
            InputEntry::new(
                1,
                InputSourceKind::HostInterrupt,
                "host",
                InputPayload::Interrupt { irq: 11 },
            ),
        )
        .unwrap();
        mgr.finalize(&id).unwrap();
        assert!(mgr.get(&id).unwrap().finalized);
        let err = mgr
            .append(
                &id,
                InputEntry::new(
                    2,
                    InputSourceKind::HostInterrupt,
                    "host",
                    InputPayload::Interrupt { irq: 12 },
                ),
            )
            .unwrap_err();
        assert!(matches!(err, InputLogError::AlreadyFinalized { .. }));
    }

    #[test]
    fn finalize_is_idempotent() {
        let mut mgr = InputLogManager::new();
        let id = mgr.create("m0");
        mgr.finalize(&id).unwrap();
        mgr.finalize(&id).unwrap(); // no-op on already-finalized
    }

    #[test]
    fn declare_source_records_on_log() {
        let mut mgr = InputLogManager::new();
        let id = mgr.create("m0");
        mgr.declare_source(
            &id,
            InputSource::new("ne2k-pci-0", InputSourceKind::NetworkReceive, false),
        )
        .unwrap();
        let log = mgr.get(&id).unwrap();
        assert_eq!(log.sources.len(), 1);
        assert_eq!(log.sources[0].source_id, "ne2k-pci-0");
    }

    #[test]
    fn declare_source_on_finalized_log_fails() {
        let mut mgr = InputLogManager::new();
        let id = mgr.create("m0");
        mgr.finalize(&id).unwrap();
        let err = mgr
            .declare_source(
                &id,
                InputSource::new("rtc", InputSourceKind::WallClock, false),
            )
            .unwrap_err();
        assert!(matches!(err, InputLogError::AlreadyFinalized { .. }));
    }

    // ---- convenience recorders ----

    #[test]
    fn convenience_recorders_route_to_correct_variants() {
        let mut mgr = InputLogManager::new();
        let id = mgr.create("m0");
        mgr.record_network_frame(&id, 10, "ne2k-pci-0", vec![0xAA, 0xBB])
            .unwrap();
        mgr.record_console_bytes(&id, 20, "uart-com1", b"abc".to_vec())
            .unwrap();
        mgr.record_wall_clock(&id, 30, "rtc", 1234567).unwrap();
        mgr.record_host_interrupt(&id, 40, "host", 11).unwrap();
        let log = mgr.get(&id).unwrap();
        assert_eq!(log.entries.len(), 4);
        assert_eq!(log.entries[0].source_kind, InputSourceKind::NetworkReceive);
        assert_eq!(log.entries[1].source_kind, InputSourceKind::ConsoleInput);
        assert_eq!(log.entries[2].source_kind, InputSourceKind::WallClock);
        assert_eq!(log.entries[3].source_kind, InputSourceKind::HostInterrupt);
        match &log.entries[3].payload {
            InputPayload::Interrupt { irq } => assert_eq!(*irq, 11),
            _ => panic!("expected Interrupt"),
        }
    }

    // ---- forget ----

    #[test]
    fn forget_removes_log() {
        let mut mgr = InputLogManager::new();
        let id = mgr.create("m0");
        assert!(mgr.forget(&id));
        assert_eq!(mgr.len(), 0);
        assert!(!mgr.forget(&id));
    }

    // ---- size accounting + serde ----

    #[test]
    fn approximate_total_bytes_sums_all_entries() {
        let mut mgr = InputLogManager::new();
        let id = mgr.create("m0");
        mgr.record_network_frame(&id, 10, "ne2k", vec![0u8; 1500])
            .unwrap();
        mgr.record_wall_clock(&id, 20, "rtc", 42).unwrap();
        let log = mgr.get(&id).unwrap();
        assert_eq!(log.approximate_total_bytes(), 1500 + 8);
    }

    #[test]
    fn input_log_json_roundtrip() {
        let mut mgr = InputLogManager::new();
        let id = mgr.create("m0");
        mgr.record_network_frame(&id, 10, "ne2k", vec![0xDE, 0xAD])
            .unwrap();
        mgr.finalize(&id).unwrap();
        let log = mgr.get(&id).unwrap();
        let json = log.to_json().unwrap();
        let parsed = InputLog::from_json(&json).unwrap();
        assert_eq!(&parsed, log);
    }
}
