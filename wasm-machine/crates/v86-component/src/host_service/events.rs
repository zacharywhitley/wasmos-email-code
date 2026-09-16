//! H1.5 — Event and status API.
//!
//! Structured event stream for machine lifecycle observation.
//! Events are typed, timestamped, and bound to instance_id.

use super::request::InstanceState;

// ================================================================
// Events
// ================================================================

/// A lifecycle event for a machine instance.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MachineEvent {
    /// Instance this event belongs to.
    pub instance_id: String,
    /// Machine identity.
    pub machine_id: String,
    /// Event kind.
    pub kind: EventKind,
    /// Human-readable detail.
    pub detail: String,
    /// Timestamp (ISO 8601).
    pub timestamp: String,
    /// Sequence number within the instance.
    pub sequence: u64,
}

/// Event kinds covering the full lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventKind {
    /// Request received and validated.
    RequestReceived,
    /// Admission completed (admitted, denied, or queued).
    AdmissionCompleted,
    /// Artifact materialization started.
    MaterializationStarted,
    /// Artifact materialization completed.
    MaterializationCompleted,
    /// Instance starting.
    Starting,
    /// Instance running.
    Running,
    /// Instance stopping.
    Stopping,
    /// Instance stopped normally.
    Stopped,
    /// Instance failed.
    Failed,
    /// Snapshot taken.
    SnapshotTaken,
    /// Error during lifecycle.
    Error,
}

// ================================================================
// Event log
// ================================================================

/// Append-only event log for a host.
#[derive(Debug, Clone)]
pub struct EventLog {
    events: Vec<MachineEvent>,
}

impl EventLog {
    pub fn new() -> Self {
        Self { events: Vec::new() }
    }

    /// Append an event.
    pub fn push(&mut self, event: MachineEvent) {
        self.events.push(event);
    }

    /// Emit a lifecycle event with auto-sequencing.
    pub fn emit(
        &mut self,
        instance_id: &str,
        machine_id: &str,
        kind: EventKind,
        detail: &str,
        timestamp: &str,
    ) {
        let sequence = self.events.iter()
            .filter(|e| e.instance_id == instance_id)
            .count() as u64;

        self.push(MachineEvent {
            instance_id: instance_id.into(),
            machine_id: machine_id.into(),
            kind,
            detail: detail.into(),
            timestamp: timestamp.into(),
            sequence,
        });
    }

    /// Get all events.
    pub fn all(&self) -> &[MachineEvent] {
        &self.events
    }

    /// Get events for a specific instance.
    pub fn for_instance(&self, instance_id: &str) -> Vec<&MachineEvent> {
        self.events.iter()
            .filter(|e| e.instance_id == instance_id)
            .collect()
    }

    /// Get events of a specific kind.
    pub fn by_kind(&self, kind: EventKind) -> Vec<&MachineEvent> {
        self.events.iter()
            .filter(|e| e.kind == kind)
            .collect()
    }

    /// Get the latest event for an instance.
    pub fn latest(&self, instance_id: &str) -> Option<&MachineEvent> {
        self.events.iter()
            .rev()
            .find(|e| e.instance_id == instance_id)
    }

    /// Total event count.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Export as JSON (for GET /events).
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(&self.events).unwrap_or_default()
    }

    /// Export events for an instance as JSON.
    pub fn instance_json(&self, instance_id: &str) -> String {
        let events: Vec<&MachineEvent> = self.for_instance(instance_id);
        serde_json::to_string_pretty(&events).unwrap_or_default()
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn emit_lifecycle(log: &mut EventLog) {
        let id = "wm-0001";
        let mid = "blake3:abc123";
        let t = "2026-04-25T00:00:00Z";

        log.emit(id, mid, EventKind::RequestReceived, "POST /machines", t);
        log.emit(id, mid, EventKind::AdmissionCompleted, "admitted", t);
        log.emit(id, mid, EventKind::MaterializationStarted, "3 artifacts", t);
        log.emit(id, mid, EventKind::MaterializationCompleted, "all verified", t);
        log.emit(id, mid, EventKind::Starting, "wasmtime launch", t);
        log.emit(id, mid, EventKind::Running, "pid 12345", t);
        log.emit(id, mid, EventKind::Stopped, "exit 0", t);
    }

    #[test]
    fn lifecycle_events_sequenced() {
        let mut log = EventLog::new();
        emit_lifecycle(&mut log);

        let events = log.for_instance("wm-0001");
        assert_eq!(events.len(), 7);

        for (i, event) in events.iter().enumerate() {
            assert_eq!(event.sequence, i as u64);
        }
    }

    #[test]
    fn latest_event() {
        let mut log = EventLog::new();
        emit_lifecycle(&mut log);

        let latest = log.latest("wm-0001").unwrap();
        assert_eq!(latest.kind, EventKind::Stopped);
        assert_eq!(latest.sequence, 6);
    }

    #[test]
    fn filter_by_kind() {
        let mut log = EventLog::new();
        emit_lifecycle(&mut log);

        let stopped = log.by_kind(EventKind::Stopped);
        assert_eq!(stopped.len(), 1);
        assert_eq!(stopped[0].detail, "exit 0");
    }

    #[test]
    fn multiple_instances() {
        let mut log = EventLog::new();
        let t = "2026-04-25T00:00:00Z";

        log.emit("wm-0001", "blake3:aaa", EventKind::Running, "ok", t);
        log.emit("wm-0002", "blake3:bbb", EventKind::Running, "ok", t);
        log.emit("wm-0001", "blake3:aaa", EventKind::Stopped, "exit 0", t);

        assert_eq!(log.for_instance("wm-0001").len(), 2);
        assert_eq!(log.for_instance("wm-0002").len(), 1);
        assert_eq!(log.len(), 3);
    }

    #[test]
    fn machine_id_preserved() {
        let mut log = EventLog::new();
        log.emit("wm-0001", "blake3:abc123", EventKind::Running, "ok", "t");

        let event = &log.all()[0];
        assert_eq!(event.machine_id, "blake3:abc123");
        assert_eq!(event.instance_id, "wm-0001");
    }

    #[test]
    fn json_export() {
        let mut log = EventLog::new();
        log.emit("wm-0001", "blake3:abc", EventKind::Running, "ok", "t");

        let json = log.to_json();
        let parsed: Vec<MachineEvent> = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, EventKind::Running);
    }

    #[test]
    fn instance_json_export() {
        let mut log = EventLog::new();
        let t = "t";
        log.emit("wm-0001", "blake3:aaa", EventKind::Running, "ok", t);
        log.emit("wm-0002", "blake3:bbb", EventKind::Running, "ok", t);

        let json = log.instance_json("wm-0001");
        let parsed: Vec<MachineEvent> = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].instance_id, "wm-0001");
    }

    #[test]
    fn event_json_roundtrip() {
        let event = MachineEvent {
            instance_id: "wm-0001".into(),
            machine_id: "blake3:abc".into(),
            kind: EventKind::AdmissionCompleted,
            detail: "admitted".into(),
            timestamp: "2026-04-25T00:00:00Z".into(),
            sequence: 1,
        };

        let json = serde_json::to_string(&event).unwrap();
        let parsed: MachineEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.kind, EventKind::AdmissionCompleted);
        assert_eq!(parsed.sequence, 1);
    }

    #[test]
    fn empty_instance_returns_empty() {
        let log = EventLog::new();
        assert!(log.for_instance("nonexistent").is_empty());
        assert!(log.latest("nonexistent").is_none());
    }
}
