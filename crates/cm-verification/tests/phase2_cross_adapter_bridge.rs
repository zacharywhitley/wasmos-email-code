//! Phase 2.5 cross-adapter bridge — real-runtime outcomes replayed
//! through the ComponentInstantiation TLA+ transition vocabulary.
//!
//! The roadmap §2.5 scope asks for the real-runtime adapter and the
//! abstract-state adapter to agree. Direct byte-level comparison is
//! not meaningful (one works on compiled bytes, the other on model
//! identifiers), so the bridge projects each real outcome into the
//! shared canonical-trace schema:
//!
//! - `Ready { export_names }` → DeclareInstance + DeclareExport (one
//!   per export) + BeginInstantiate + AllocateInstance +
//!   InitializeInstance + PublishExport (one per export) +
//!   CompleteInstantiate — the "happy path" through the abstract
//!   state machine.
//! - `Rejected { trap: "UnsatisfiedImport", .. }` → DeclareInstance
//!   + DeclareImport + BeginInstantiate + AllocateInstance (expects
//!   UnsatisfiedImport) + FailInstantiate.
//! - Other `Rejected { trap, .. }` → DeclareInstance +
//!   BeginInstantiate + FailInstantiate (abstract catch-all; the
//!   specific trap kind is recorded in `configuration`).
//!
//! The projected trace runs through `InstantiationWorld`. A
//! projection that the abstract adapter rejects would be a bug in
//! the projection (fail the test), not a free pass for the real
//! adapter.

use std::path::PathBuf;

use cm_verification::{
    replay_instantiation::InstantiationWorld,
    replay_instantiation_real::{instantiate_component, InstantiateOutcome},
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
    let mut m = std::collections::BTreeMap::new();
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

fn project_outcome_to_trace(fixture: &str, outcome: &InstantiateOutcome) -> CanonicalTrace {
    let mut steps = Vec::<TraceStep>::new();
    let mut idx: u32 = 0;

    steps.push(mk_step(
        idx,
        "DeclareInstance",
        &[("i", "i0"), ("c", "c0")],
        Some(ExpectedOutcome::Succeeded),
    ));
    idx += 1;

    match outcome {
        InstantiateOutcome::Ready { export_names } => {
            for (n, name) in export_names.iter().enumerate() {
                let eid = format!("e{n}");
                steps.push(mk_step(
                    idx,
                    "DeclareExport",
                    &[("i", "i0"), ("e", &eid), ("n", name.as_str()), ("t", "t0")],
                    Some(ExpectedOutcome::Succeeded),
                ));
                idx += 1;
            }
            steps.push(mk_step(
                idx,
                "BeginInstantiate",
                &[("i", "i0")],
                Some(ExpectedOutcome::Succeeded),
            ));
            idx += 1;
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
            for (n, _) in export_names.iter().enumerate() {
                let eid = format!("e{n}");
                steps.push(mk_step(
                    idx,
                    "PublishExport",
                    &[("i", "i0"), ("e", &eid)],
                    Some(ExpectedOutcome::Succeeded),
                ));
                idx += 1;
            }
            steps.push(mk_step(
                idx,
                "CompleteInstantiate",
                &[("i", "i0")],
                Some(ExpectedOutcome::Succeeded),
            ));
        }
        InstantiateOutcome::Rejected { trap, .. } => {
            if *trap == "UnsatisfiedImport" {
                steps.push(mk_step(
                    idx,
                    "DeclareImport",
                    &[("i", "i0"), ("im", "im0"), ("n", "needs"), ("t", "tneeds")],
                    Some(ExpectedOutcome::Succeeded),
                ));
                idx += 1;
                steps.push(mk_step(
                    idx,
                    "BeginInstantiate",
                    &[("i", "i0")],
                    Some(ExpectedOutcome::Succeeded),
                ));
                idx += 1;
                steps.push(mk_step(
                    idx,
                    "AllocateInstance",
                    &[("i", "i0")],
                    Some(ExpectedOutcome::Rejected {
                        trap: "UnsatisfiedImport".to_string(),
                    }),
                ));
                idx += 1;
                steps.push(mk_step(
                    idx,
                    "FailInstantiate",
                    &[("i", "i0")],
                    Some(ExpectedOutcome::Succeeded),
                ));
            } else {
                steps.push(mk_step(
                    idx,
                    "BeginInstantiate",
                    &[("i", "i0")],
                    Some(ExpectedOutcome::Succeeded),
                ));
                idx += 1;
                steps.push(mk_step(
                    idx,
                    "FailInstantiate",
                    &[("i", "i0")],
                    Some(ExpectedOutcome::Succeeded),
                ));
            }
        }
    }

    CanonicalTrace {
        schema_version: 1,
        model: "cm.component-instantiation".to_string(),
        model_version: 1,
        configuration: format!("real-runtime:{fixture}"),
        result: TraceResult::Scenario,
        violated_property: None,
        steps,
    }
}

fn bridge(fixture: &str) {
    let bytes = fixture_bytes(fixture);
    // 1. Drive the real runtime once.
    let outcome =
        instantiate_component(&bytes).unwrap_or_else(|e| panic!("real runtime: {fixture}: {e}"));
    // 2. Project the outcome into a canonical trace.
    let trace = project_outcome_to_trace(fixture, &outcome);
    // 3. Replay the trace through the abstract adapter.
    let mut world = InstantiationWorld::new();
    world
        .replay(&trace)
        .unwrap_or_else(|e| panic!("abstract replay rejected projection for {fixture}: {e}"));
    // 4. Cross-check the two adapters agree on observable final
    //    state.  This is where the bridge earns its name — a
    //    projection that satisfied the abstract machine but did
    //    not line up with the real runtime's output would slip
    //    through steps 1-3; step 4 catches it.
    use cm_verification::replay_instantiation::InstanceState;
    match &outcome {
        InstantiateOutcome::Ready { export_names } => {
            assert_eq!(
                world.instance_state("i0"),
                Some(InstanceState::Ready),
                "bridge {fixture}: abstract did not reach Ready"
            );
            let mut real = export_names.clone();
            real.sort();
            let abstract_names = world.published_exports_of("i0");
            assert_eq!(
                abstract_names, real,
                "bridge {fixture}: abstract published-exports disagree with real-runtime exports"
            );
        }
        InstantiateOutcome::Rejected { .. } => {
            assert_eq!(
                world.instance_state("i0"),
                Some(InstanceState::Failed),
                "bridge {fixture}: abstract did not reach Failed on real rejection"
            );
        }
    }
}

#[test]
fn bridge_01_scalar() {
    bridge("01-scalar");
}

#[test]
fn bridge_02_multi_param() {
    bridge("02-multi-param");
}

#[test]
fn bridge_11_two_modules() {
    bridge("11-two-modules");
}

#[test]
fn bridge_00_empty() {
    bridge("00-empty");
}

#[test]
fn bridge_13_composition() {
    bridge("13-composition");
}
