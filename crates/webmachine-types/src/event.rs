//! Machine lifecycle events.

use crate::instance::InstanceState;

/// A machine lifecycle event.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MachineEvent {
    pub seq: u64,
    pub instance_id: String,
    pub kind: EventKind,
    pub timestamp_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventKind {
    RequestReceived,
    AdmissionCompleted,
    MaterializationStarted,
    MaterializationCompleted,
    Starting,
    Running,
    Stopping,
    Stopped,
    Failed,
    SnapshotTaken,
    TransportPrepared,
    TransportCompleted,
    Error,
}

/// Append-only event log with per-instance sequencing.
#[derive(Debug, Clone, Default)]
pub struct EventLog {
    events: Vec<MachineEvent>,
    next_seq: u64,
}

impl EventLog {
    pub fn new() -> Self {
        Self { events: Vec::new(), next_seq: 1 }
    }

    pub fn emit(&mut self, instance_id: &str, kind: EventKind, detail: &str) {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.events.push(MachineEvent {
            seq,
            instance_id: instance_id.into(),
            kind,
            timestamp_ms: now_ms(),
            detail: detail.into(),
        });
    }

    pub fn events_for(&self, instance_id: &str) -> Vec<&MachineEvent> {
        self.events.iter().filter(|e| e.instance_id == instance_id).collect()
    }

    pub fn events_since(&self, seq: u64) -> Vec<&MachineEvent> {
        self.events.iter().filter(|e| e.seq > seq).collect()
    }

    pub fn all(&self) -> &[MachineEvent] {
        &self.events
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
