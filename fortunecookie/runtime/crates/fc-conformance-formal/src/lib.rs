//! FC-FV-03/04 — formal-verification observation hook.
//!
//! Plan §4 reference. Standalone crate so its tests build with
//! only `serde` + `serde_json` — no fc-conformance dev-dep baggage
//! (which pulls in a wasmtime adapter + its facade check). The
//! crate was factored out of `fc-conformance::formal` for exactly
//! that reason.
//!
//! ## What this module exports
//!
//! - `FormalEvent` — the shared observation shape.
//! - `EventOutcome` — classification of the implementation's
//!   response to an observed step.
//! - `FormalRecorder` — append-only recorder that assigns
//!   monotonic `sequence` and emits JSON matching
//!   cm-verification's trace-schema v1.
//!
//! ## Boundary with cm-verification
//!
//! `cm-verification`'s subsystem adapters own the abstraction
//! function α and the Level-1 / Level-2 / Level-3 checkers. This
//! crate produces the raw observation stream they consume.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// One observable transition the FC implementation emitted.
///
/// The shape matches `cm-verification`'s `TraceStep` so a recorded
/// sequence can be handed to the shared history checker without
/// conversion.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FormalEvent {
    /// Monotonic index within a single recording.
    pub sequence: u64,
    /// Model-side operation name
    /// (`SubmitAllowed`, `SubmitDenied`, `Cancel`, `Expire`, …).
    pub operation: String,
    /// Named abstract arguments.
    pub arguments: BTreeMap<String, serde_json::Value>,
    /// Classification of the implementation's response.
    pub outcome: EventOutcome,
}

/// What the implementation reported for the step.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EventOutcome {
    /// Call succeeded and mutated state.
    Applied,
    /// No-op per §26 idempotent-replay.
    NoOp,
    /// Rejected (VersionMismatch, ResponseIdConflict, terminal
    /// ingress, …). `kind` is the short discriminant label.
    Rejected {
        /// Short discriminant label.
        kind: String,
    },
    /// Observed-without-mutating.
    Observed,
}

/// Append-only recorder.
#[derive(Debug, Default)]
pub struct FormalRecorder {
    events: Vec<FormalEvent>,
    next_sequence: u64,
}

impl FormalRecorder {
    /// Create an empty recorder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one event; `sequence` is assigned monotonically.
    pub fn record(
        &mut self,
        operation: impl Into<String>,
        arguments: BTreeMap<String, serde_json::Value>,
        outcome: EventOutcome,
    ) -> &FormalEvent {
        let event = FormalEvent {
            sequence: self.next_sequence,
            operation: operation.into(),
            arguments,
            outcome,
        };
        self.next_sequence += 1;
        self.events.push(event);
        self.events.last().unwrap()
    }

    /// Immutable view of the recorded events.
    pub fn events(&self) -> &[FormalEvent] {
        &self.events
    }

    /// Consume and return the event vector.
    pub fn into_events(self) -> Vec<FormalEvent> {
        self.events
    }

    /// Serialize as JSON (trace-schema v1 shape).
    ///
    /// # Errors
    /// `serde_json::Error` on serialization failure.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&self.events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorder_assigns_monotonic_sequence() {
        let mut rec = FormalRecorder::new();
        rec.record("SubmitAllowed", BTreeMap::new(), EventOutcome::Applied);
        rec.record("Cancel", BTreeMap::new(), EventOutcome::Applied);
        rec.record(
            "SubmitDenied",
            BTreeMap::new(),
            EventOutcome::Rejected {
                kind: "terminal-ingress".to_string(),
            },
        );
        let events = rec.events();
        assert_eq!(events[0].sequence, 0);
        assert_eq!(events[1].sequence, 1);
        assert_eq!(events[2].sequence, 2);
    }

    #[test]
    fn recorder_round_trips_json() {
        let mut rec = FormalRecorder::new();
        let mut args = BTreeMap::new();
        args.insert("request".to_string(), serde_json::json!("r0"));
        rec.record("Cancel", args, EventOutcome::Applied);
        let json = rec.to_json().expect("serialize");
        let decoded: Vec<FormalEvent> = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded, rec.events());
    }

    #[test]
    fn rejected_variant_carries_kind_label() {
        let outcome = EventOutcome::Rejected {
            kind: "version-mismatch".to_string(),
        };
        let json = serde_json::to_string(&outcome).expect("serialize");
        assert!(json.contains("rejected"));
        assert!(json.contains("version-mismatch"));
    }
}
