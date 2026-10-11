//! §38–§39 Telemetry + profiling hooks.
//!
//! The adapter fires structured events at the four key
//! lifecycle points — load, compile, infer, evict — and a
//! caller-supplied [`Telemetry`] sink decides what to do with
//! them (log, stream to a dashboard, feed the planner's perf
//! DB, etc.). The sink is an owned trait object so it can be
//! captured cheaply and swapped for tests.
//!
//! # Wire shape
//!
//! ```text
//!   TelemetrySink::emit(TelemetryEvent::Load { .. })
//!   TelemetrySink::emit(TelemetryEvent::Compile { .. })
//!   TelemetrySink::emit(TelemetryEvent::Infer { .. })
//! ```
//!
//! Every event carries an `engine_id`, `device`, `model_digest`
//! triple so a single sink can dispatch multi-engine traffic.

use std::sync::Mutex;
use std::time::Duration;

/// One structured event emitted by the adapter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TelemetryEvent {
    /// A `load` call completed successfully or failed.
    Load {
        engine_id: String,
        device: String,
        model_digest: String,
        /// Wall-clock duration to load + compile.
        elapsed: Duration,
        /// Empty for success; a short error label for failure
        /// (`"invalid-model"`, `"unsatisfiable-capability"`).
        outcome: EventOutcome,
    },
    /// A compile-pass was hit — separate from `Load` when the
    /// caller wants to distinguish the read + compile stages.
    Compile {
        engine_id: String,
        device: String,
        model_digest: String,
        elapsed: Duration,
        outcome: EventOutcome,
    },
    /// A single `infer` invocation completed.
    Infer {
        engine_id: String,
        device: String,
        model_digest: String,
        /// Wall-clock duration for the infer call only —
        /// excludes any preprocessing / postprocessing the
        /// caller does around it.
        elapsed: Duration,
        outcome: EventOutcome,
    },
    /// The compiled model was evicted from a cache.
    Evict {
        engine_id: String,
        device: String,
        model_digest: String,
        reason: String,
    },
}

impl TelemetryEvent {
    /// Short constant label for logging + filtering.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Load { .. } => "load",
            Self::Compile { .. } => "compile",
            Self::Infer { .. } => "infer",
            Self::Evict { .. } => "evict",
        }
    }

    /// Extract the engine id every event carries.
    pub fn engine_id(&self) -> &str {
        match self {
            Self::Load { engine_id, .. }
            | Self::Compile { engine_id, .. }
            | Self::Infer { engine_id, .. }
            | Self::Evict { engine_id, .. } => engine_id,
        }
    }
}

/// Success / failure discriminator on an event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EventOutcome {
    Ok,
    /// A short lowercase-hyphenated label
    /// (`"unsatisfiable-capability"`, `"invalid-model"`).
    Err(String),
}

impl EventOutcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok)
    }
}

/// Sink that consumes telemetry events. Implementations should
/// be cheap — `emit` runs on the hot inference path.
pub trait Telemetry: Send + Sync {
    fn emit(&self, event: TelemetryEvent);
}

/// No-op sink; the adapter installs this when no explicit sink
/// is configured, so telemetry emission is always safe to call.
#[derive(Debug, Default)]
pub struct NullTelemetry;

impl Telemetry for NullTelemetry {
    fn emit(&self, _event: TelemetryEvent) {}
}

/// In-memory sink that stores every event — useful for tests
/// and for a caller that wants to snapshot recent traffic.
#[derive(Debug, Default)]
pub struct RecordingTelemetry {
    events: Mutex<Vec<TelemetryEvent>>,
}

impl RecordingTelemetry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot of every event captured so far, in the order
    /// they were emitted.
    pub fn snapshot(&self) -> Vec<TelemetryEvent> {
        self.events.lock().unwrap().clone()
    }

    /// Number of events emitted.
    pub fn len(&self) -> usize {
        self.events.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Filter the snapshot to a specific event kind.
    pub fn by_kind(&self, kind: &str) -> Vec<TelemetryEvent> {
        self.snapshot()
            .into_iter()
            .filter(|e| e.kind() == kind)
            .collect()
    }
}

impl Telemetry for RecordingTelemetry {
    fn emit(&self, event: TelemetryEvent) {
        self.events.lock().unwrap().push(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn load_event(dev: &str) -> TelemetryEvent {
        TelemetryEvent::Load {
            engine_id: "cognition:openvino".into(),
            device: dev.into(),
            model_digest: "sha256:abc".into(),
            elapsed: Duration::from_millis(273),
            outcome: EventOutcome::Ok,
        }
    }

    #[test]
    fn null_sink_swallows() {
        let sink = NullTelemetry;
        sink.emit(load_event("CPU"));
    }

    #[test]
    fn recording_sink_captures_events() {
        let sink = RecordingTelemetry::new();
        assert!(sink.is_empty());
        sink.emit(load_event("CPU"));
        sink.emit(load_event("GPU.0"));
        assert_eq!(sink.len(), 2);
    }

    #[test]
    fn recording_sink_filters_by_kind() {
        let sink = RecordingTelemetry::new();
        sink.emit(load_event("CPU"));
        sink.emit(TelemetryEvent::Infer {
            engine_id: "cognition:openvino".into(),
            device: "CPU".into(),
            model_digest: "sha256:abc".into(),
            elapsed: Duration::from_millis(3),
            outcome: EventOutcome::Ok,
        });
        assert_eq!(sink.by_kind("load").len(), 1);
        assert_eq!(sink.by_kind("infer").len(), 1);
        assert_eq!(sink.by_kind("compile").len(), 0);
    }

    #[test]
    fn event_kind_labels() {
        assert_eq!(load_event("CPU").kind(), "load");
        assert_eq!(
            TelemetryEvent::Evict {
                engine_id: "e".into(),
                device: "CPU".into(),
                model_digest: "sha256:abc".into(),
                reason: "capacity".into()
            }
            .kind(),
            "evict"
        );
    }

    #[test]
    fn event_engine_id_extraction() {
        let ev = load_event("CPU");
        assert_eq!(ev.engine_id(), "cognition:openvino");
    }

    #[test]
    fn arc_sink_is_shareable() {
        let sink: Arc<dyn Telemetry> = Arc::new(RecordingTelemetry::new());
        sink.emit(load_event("CPU"));
    }

    #[test]
    fn outcome_error_label() {
        let ev = TelemetryEvent::Load {
            engine_id: "cognition:openvino".into(),
            device: "GPU.0".into(),
            model_digest: "sha256:abc".into(),
            elapsed: Duration::from_millis(1),
            outcome: EventOutcome::Err("invalid-model".into()),
        };
        match ev {
            TelemetryEvent::Load { outcome, .. } => {
                assert!(!outcome.is_ok());
                assert_eq!(outcome, EventOutcome::Err("invalid-model".into()));
            }
            _ => panic!("wrong variant"),
        }
    }
}
