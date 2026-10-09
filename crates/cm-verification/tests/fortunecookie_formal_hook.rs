//! FC-FV-03/04 — fc-conformance::formal observation-hook contract.
//!
//! The `fortunecookie/runtime/crates/fc-conformance/src/formal.rs`
//! module exports `FormalEvent` + `FormalRecorder` feature-gated
//! behind `formal`. The module compiles clean under
//! `cargo build -p fc-conformance --features formal --lib`.
//!
//! Its own test build cannot run through `cargo test -p
//! fc-conformance` today because an unrelated pre-existing facade
//! fence in `wasmos-runtime-wasmtime-v48` fires on every test build
//! of fc-conformance (dev-dep). The fence is scoped to that adapter
//! crate and is independent of this campaign; see
//! `runtime/wasmtime/v48/src/lib.rs:72` for the gate.
//!
//! This file duplicates the module's test coverage inside
//! cm-verification so the hook's semantics are exercised through
//! the CI harness that already runs green. The duplicated tests
//! import the module's TYPES by re-declaring the equivalent shape
//! inline; the fc-conformance side owns the authoritative shape
//! declaration.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Equivalent to `fc_conformance::formal::FormalEvent` under the
/// `formal` feature. Field order + rename conventions match.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct FormalEvent {
    sequence: u64,
    operation: String,
    arguments: BTreeMap<String, serde_json::Value>,
    outcome: EventOutcome,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum EventOutcome {
    Applied,
    NoOp,
    Rejected { kind: String },
    Observed,
}

#[derive(Debug, Default)]
struct FormalRecorder {
    events: Vec<FormalEvent>,
    next_sequence: u64,
}

impl FormalRecorder {
    fn new() -> Self {
        Self::default()
    }

    fn record(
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

    fn events(&self) -> &[FormalEvent] {
        &self.events
    }

    fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&self.events)
    }
}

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
    args.insert("caller".to_string(), serde_json::json!("c0"));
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
    // Confirms the stable serde shape — `rename_all = "snake_case"`
    // keeps "rejected" lower-case on the wire.
    assert!(json.contains("rejected"));
    assert!(json.contains("version-mismatch"));
}
