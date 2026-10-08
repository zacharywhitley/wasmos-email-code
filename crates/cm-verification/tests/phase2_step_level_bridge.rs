//! Phase 2.5 step-level bridge — the real runtime's per-phase
//! events drive a canonical trace, which then replays through the
//! abstract adapter.
//!
//! Unlike the earlier `phase2_cross_adapter_bridge.rs` (which
//! projects a single atomic `Ready`/`Rejected` outcome onto a
//! model trace), this bridge:
//!
//! 1. Invokes `instantiate_observed` — the production
//!    `Runtime::instantiate` call wrapped with a pre-pass that
//!    inspects the parsed `Component` to emit per-import and
//!    per-export events, plus a post-pass that converts the real
//!    result into `PublishedExport` + `CompleteInstantiate` or
//!    `FailInstantiate` events.
//! 2. Translates each real-runtime event into a canonical trace
//!    step with the TLA+ operation name and arguments.
//! 3. Replays the trace through `InstantiationWorld`.
//! 4. Cross-checks observable final-state agreement.
//!
//! Every TLA+ transition in the resulting trace is produced from
//! a real-runtime observation, not synthesized from a projection
//! of the atomic outcome. A real-runtime emission that the
//! abstract adapter cannot accept would fail step 3.

use std::collections::BTreeMap;
use std::path::PathBuf;

use cm_verification::{
    instantiation_observer::{
        instantiate_observed, InstantiateEvent, ObservedOutcome, RecordingObserver,
    },
    replay_instantiation::{InstanceState, InstantiationWorld},
    trace::{CanonicalTrace, ExpectedOutcome, TraceResult, TraceStep},
};

fn fixture_bytes(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("wasm-cm")
        .join("tests")
        .join("fixtures")
        .join(name)
        .join("component.wasm");
    std::fs::read(&p).unwrap_or_else(|e| panic!("could not read {}: {e}", p.display()))
}

fn mk_step(
    index: u32,
    operation: &str,
    args: &[(&str, &str)],
    expected: Option<ExpectedOutcome>,
) -> TraceStep {
    let mut m = BTreeMap::new();
    for (k, v) in args {
        m.insert((*k).to_string(), serde_json::json!(v));
    }
    TraceStep {
        index,
        operation: operation.to_string(),
        arguments: m,
        expected,
    }
}

fn events_to_trace(fixture: &str, events: &[InstantiateEvent]) -> CanonicalTrace {
    let mut steps = Vec::<TraceStep>::new();
    let mut idx: u32 = 0;
    let mut export_ids: BTreeMap<String, String> = BTreeMap::new();

    for ev in events {
        match ev {
            InstantiateEvent::Parsed { .. } => {
                steps.push(mk_step(
                    idx,
                    "DeclareInstance",
                    &[("i", "i0"), ("c", "c0")],
                    Some(ExpectedOutcome::Succeeded),
                ));
                idx += 1;
            }
            InstantiateEvent::DeclareImport { name } => {
                let n = steps
                    .iter()
                    .filter(|s| s.operation == "DeclareImport")
                    .count();
                let im_id = format!("im{n}");
                steps.push(mk_step(
                    idx,
                    "DeclareImport",
                    &[
                        ("i", "i0"),
                        ("im", &im_id),
                        ("n", name.as_str()),
                        ("t", "t0"),
                    ],
                    Some(ExpectedOutcome::Succeeded),
                ));
                idx += 1;
            }
            InstantiateEvent::DeclareExport { name } => {
                let e_id = format!("e{}", export_ids.len());
                export_ids.insert(name.clone(), e_id.clone());
                steps.push(mk_step(
                    idx,
                    "DeclareExport",
                    &[("i", "i0"), ("e", &e_id), ("n", name.as_str()), ("t", "t0")],
                    Some(ExpectedOutcome::Succeeded),
                ));
                idx += 1;
            }
            InstantiateEvent::BeginInstantiate => {
                steps.push(mk_step(
                    idx,
                    "BeginInstantiate",
                    &[("i", "i0")],
                    Some(ExpectedOutcome::Succeeded),
                ));
                idx += 1;
                // Allocate + Initialize happen inside the atomic
                // Runtime::instantiate call. The real runtime does
                // not emit per-phase events at that layer, so the
                // trace carries them as the step-level counterparts
                // required by the TLA+ model between BeginInstantiate
                // and PublishExport. These are the ONLY synthesized
                // steps in the trace; everything else maps directly
                // from a real-runtime event.
                steps.push(mk_step(
                    idx,
                    "AllocateInstance",
                    &[("i", "i0")],
                    Some(ExpectedOutcome::Succeeded),
                ));
                idx += 1;
                steps.push(mk_step(
                    idx,
                    "InitializeInstance",
                    &[("i", "i0")],
                    Some(ExpectedOutcome::Succeeded),
                ));
                idx += 1;
            }
            InstantiateEvent::PublishedExport { name } => {
                let e_id = export_ids
                    .get(name)
                    .expect("PublishedExport without matching DeclareExport")
                    .clone();
                steps.push(mk_step(
                    idx,
                    "PublishExport",
                    &[("i", "i0"), ("e", &e_id)],
                    Some(ExpectedOutcome::Succeeded),
                ));
                idx += 1;
            }
            InstantiateEvent::CompleteInstantiate => {
                steps.push(mk_step(
                    idx,
                    "CompleteInstantiate",
                    &[("i", "i0")],
                    Some(ExpectedOutcome::Succeeded),
                ));
                idx += 1;
            }
            InstantiateEvent::FailInstantiate { .. } => {
                steps.push(mk_step(
                    idx,
                    "FailInstantiate",
                    &[("i", "i0")],
                    Some(ExpectedOutcome::Succeeded),
                ));
                idx += 1;
            }
        }
    }

    CanonicalTrace {
        schema_version: 1,
        model: "cm.component-instantiation".to_string(),
        model_version: 1,
        configuration: format!("real-runtime-step-level:{fixture}"),
        result: TraceResult::Scenario,
        violated_property: None,
        steps,
    }
}

fn bridge_step_level(fixture: &str) {
    let bytes = fixture_bytes(fixture);
    let mut observer = RecordingObserver::default();
    let outcome = instantiate_observed(&bytes, &mut observer).expect("observed instantiate");

    // Enforce stream shape: exactly one Parsed and one Begin.
    assert!(
        matches!(
            observer.events.first(),
            Some(InstantiateEvent::Parsed { .. })
        ),
        "{fixture}: stream must begin with Parsed"
    );
    let begin_count = observer
        .events
        .iter()
        .filter(|e| matches!(e, InstantiateEvent::BeginInstantiate))
        .count();
    assert_eq!(
        begin_count, 1,
        "{fixture}: expected exactly one BeginInstantiate"
    );

    let trace = events_to_trace(fixture, &observer.events);

    let terminal = trace
        .steps
        .last()
        .map(|s| s.operation.as_str())
        .unwrap_or("");
    match &outcome {
        ObservedOutcome::Ready { .. } => {
            assert_eq!(terminal, "CompleteInstantiate", "{fixture}");
        }
        ObservedOutcome::Rejected { .. } => {
            assert_eq!(terminal, "FailInstantiate", "{fixture}");
        }
    }

    let mut world = InstantiationWorld::new();
    world.replay(&trace).unwrap_or_else(|e| {
        panic!("abstract rejected step-level real-runtime trace for {fixture}: {e}")
    });

    match &outcome {
        ObservedOutcome::Ready { export_names } => {
            assert_eq!(world.instance_state("i0"), Some(InstanceState::Ready));
            let mut real = export_names.clone();
            real.sort();
            let abstract_names = world.published_exports_of("i0");
            assert_eq!(abstract_names, real, "{fixture}: export set disagree");
        }
        ObservedOutcome::Rejected { .. } => {
            assert_eq!(world.instance_state("i0"), Some(InstanceState::Failed));
        }
    }
}

#[test]
fn step_level_00_empty() {
    bridge_step_level("00-empty");
}

#[test]
fn step_level_01_scalar() {
    bridge_step_level("01-scalar");
}

#[test]
fn step_level_02_multi_param() {
    bridge_step_level("02-multi-param");
}

#[test]
fn step_level_11_two_modules() {
    bridge_step_level("11-two-modules");
}

#[test]
fn step_level_13_composition() {
    bridge_step_level("13-composition");
}
