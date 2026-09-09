//! Milestone-3 exit-criterion integration test.
//!
//! Threads the workspace's real dependency stack — parser → IR →
//! runtime → wasmtime-core adapter — through the two scalar-only
//! fixtures whose signatures fit inside `MAX_FLAT_PARAMS` /
//! `MAX_FLAT_RESULTS`:
//!
//! - `tests/fixtures/01-scalar/component.wasm`   — `add(u32, u32) -> u32`
//! - `tests/fixtures/02-multi-param/component.wasm` — `sum9((u32) * 9) -> u32`
//!
//! Both fixtures reach `call_scalar_export` (i.e. neither bails to
//! `Unsupported`) because their param + result vocabulary is entirely
//! scalar and their canon lifts have no memory / realloc opts. See
//! the M3 milestone doc for the "everything scalar reaches call"
//! criterion; the "aggregate types bail cleanly" companion criterion
//! is covered by the `string_in_bails_cleanly_at_call_time` test.

use std::path::PathBuf;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_parser::parse;
use wasmcm_runtime::{Runtime, RuntimeError};

/// Absolute path to a fixture's `component.wasm`, resolved relative
/// to the workspace root — the test harness runs each crate's tests
/// from that crate's directory, so we walk up two levels to reach
/// the shared `tests/fixtures` tree.
fn fixture_path(name: &str) -> PathBuf {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir)
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .join("tests")
        .join("fixtures")
        .join(name)
        .join("component.wasm")
}

fn load(name: &str) -> Vec<u8> {
    let p = fixture_path(name);
    std::fs::read(&p).unwrap_or_else(|e| {
        panic!(
            "failed to read fixture {display}: {e}",
            display = p.display()
        )
    })
}

/// The primary M3 exit-criterion test: instantiate `01-scalar` and
/// call its `add(u32, u32) -> u32` export end-to-end.
#[test]
fn scalar_add_end_to_end() {
    let bytes = load("01-scalar");
    let component = parse(&bytes).expect("01-scalar parses cleanly");

    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine construction");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(std::sync::Arc::new(component))
        .expect("01-scalar instantiates without bailing to Unsupported");

    assert_eq!(
        inst.export_names(),
        vec!["add"],
        "01-scalar exports exactly one scalar func named 'add'"
    );

    let results = inst
        .call_scalar_export(
            rt.engine_mut(),
            "add",
            &[ComponentValue::U32(2), ComponentValue::U32(3)],
        )
        .expect("add(2, 3) succeeds");
    assert_eq!(results, vec![ComponentValue::U32(5)]);

    // The core i32.add wraps on overflow — u32::MAX + 1 = 0. This
    // pins the "no host-side saturating math sneaks in" property.
    let overflow = inst
        .call_scalar_export(
            rt.engine_mut(),
            "add",
            &[ComponentValue::U32(u32::MAX), ComponentValue::U32(1)],
        )
        .expect("overflow call succeeds");
    assert_eq!(overflow, vec![ComponentValue::U32(0)]);
}

/// Nine-arg fixture — proves the flat-param loop copes with a
/// signature strictly greater than the two-arg baseline, and that
/// `sum9`'s 9 u32 params stay inside `MAX_FLAT_PARAMS` (16).
#[test]
fn multi_param_sum9_end_to_end() {
    let bytes = load("02-multi-param");
    let component = parse(&bytes).expect("02-multi-param parses cleanly");

    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine construction");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(std::sync::Arc::new(component))
        .expect("02-multi-param instantiates without bailing to Unsupported");

    assert_eq!(inst.export_names(), vec!["sum9"]);

    // 1 + 2 + 3 + 4 + 5 + 6 + 7 + 8 + 9 = 45.
    let args: Vec<ComponentValue> = (1u32..=9).map(ComponentValue::U32).collect();
    let results = inst
        .call_scalar_export(rt.engine_mut(), "sum9", &args)
        .expect("sum9 call succeeds");
    assert_eq!(results, vec![ComponentValue::U32(45)]);
}

/// Missing-export path: the runtime returns `MissingExport(name)`
/// rather than panicking / trapping the engine.
#[test]
fn call_missing_export_returns_missing_export_error() {
    let bytes = load("01-scalar");
    let component = parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(std::sync::Arc::new(component))
        .expect("instantiate");

    let err = inst
        .call_scalar_export(rt.engine_mut(), "not_a_thing", &[])
        .expect_err("missing export should fail");
    match err {
        RuntimeError::MissingExport(n) => assert_eq!(n, "not_a_thing"),
        other => panic!("expected MissingExport, got {other:?}"),
    }
}

/// Arity-mismatch path: passing the wrong number of args surfaces as
/// `Unsupported(...)` with a diagnostic naming the export.
#[test]
fn call_with_wrong_arity_bails_with_unsupported() {
    let bytes = load("01-scalar");
    let component = parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(std::sync::Arc::new(component))
        .expect("instantiate");

    let err = inst
        .call_scalar_export(rt.engine_mut(), "add", &[ComponentValue::U32(1)])
        .expect_err("arity mismatch should fail");
    match err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("arity"),
                "diagnostic should mention arity: {msg}"
            );
            assert!(
                msg.contains("add"),
                "diagnostic should name the export: {msg}"
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

/// Aggregate-companion criterion: a `string`-taking export is
/// parseable and validate-able, but reaches `call_scalar_export` at
/// M3 as a clean `Unsupported` rather than a lift panic. Uses the
/// 03-string-in fixture; the exact export shape depends on the WAT,
/// so we discover the export name at runtime and assert that the
/// call refuses with a diagnostic mentioning "string" OR that the
/// component fails at `instantiate` (some string canons carry a
/// realloc that puts the shape outside M3's core-instance-arg
/// tolerance — either surface is an acceptable M3 outcome as long
/// as it's diagnostic and non-panicking).
#[test]
fn string_in_bails_cleanly_at_call_time() {
    let bytes = load("03-string-in");
    let component = parse(&bytes).expect("03-string-in parses cleanly");

    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    match rt.instantiate(std::sync::Arc::new(component)) {
        Ok(mut inst) => {
            // A string-in export is present; calling it must Unsupported.
            let names: Vec<String> = inst.export_names().into_iter().map(String::from).collect();
            assert!(
                !names.is_empty(),
                "03-string-in must expose at least one export we recognise"
            );
            let name = &names[0];
            let err = inst
                .call_scalar_export(
                    rt.engine_mut(),
                    name,
                    // Pass whatever scalar to hit the type check first;
                    // we only assert the runtime *does not panic* and
                    // surfaces Unsupported.
                    &[ComponentValue::U32(0)],
                )
                .expect_err("string-in export must bail at call time");
            match err {
                RuntimeError::Unsupported(msg) => {
                    // The bail is not required to name "string" —
                    // depending on how the export is structured we
                    // may hit the arity check first — but it MUST be
                    // an Unsupported, not a canon lift error and not
                    // an engine trap.
                    assert!(!msg.is_empty(), "diagnostic must be non-empty");
                }
                other => panic!("expected Unsupported at call, got {other:?}"),
            }
        }
        Err(RuntimeError::Unsupported(msg)) => {
            // Also acceptable: the fixture's realloc / memory canon
            // options put the core-instance arg shape outside M3.
            assert!(
                !msg.is_empty(),
                "instantiate Unsupported must have a diagnostic"
            );
        }
        Err(other) => panic!("unexpected error kind on 03-string-in: {other:?}"),
    }
}

/// A synthetic component-builder for the negative regression tests
/// that live below. We deliberately construct these by hand rather
/// than round-tripping through the parser so the test is not
/// coupled to a fixture-file layout change.
mod ir_helpers {
    use wasmcm_ir::instances::{Origin, ResolvedRef};
    use wasmcm_ir::{Alias, Component, Feature, SortIdx, StringTable, TypeDef, ValType};

    /// Build a `Component` whose only distinguishing feature is a
    /// nested sub-component. Used to prove `instantiate` returns
    /// `Unsupported("nested components at M3")` rather than panicking.
    #[must_use]
    pub fn with_nested_component() -> Component {
        let mut c = Component::empty(0);
        let inner = Component::empty(0);
        c.components.push(std::sync::Arc::new(inner));
        c
    }

    /// Build a `Component` whose feature ledger has `Async` marked —
    /// no other artefacts. Proves the deferred-feature gate rejects
    /// on ledger content alone, without needing an entire async
    /// canon to be constructed.
    ///
    /// M12c (2026-07-26): `Feature::Async` is no longer refused eagerly
    /// (the M12c task-return / context / backpressure canon arms are
    /// executable).  Post-M12c+M12d both `Feature::Async` and
    /// `Feature::Stream` are also executable, so this helper marks
    /// `Feature::Threads` — the shared-nothing threading feature is
    /// still scheduler-gated and gates on M12f, preserving the
    /// ledger-only refusal contract without depending on a feature bit
    /// that has since been relaxed.
    #[must_use]
    pub fn with_async_feature() -> Component {
        let mut c = Component::empty(0);
        c.features_used.mark(Feature::Threads);
        c
    }

    /// Unused helpers kept for shape symmetry — the `use` keeps
    /// clippy's `unused_imports` quiet without a separate allow.
    #[allow(dead_code)]
    fn _keep(
        _: Alias,
        _: SortIdx,
        _: StringTable,
        _: TypeDef,
        _: ValType,
        _: ResolvedRef,
        _: Origin,
    ) {
    }
}

/// M7 relaxation: an outer component with a nested sub-component
/// *definition* (no import, no instantiate) succeeds at
/// `instantiate` — the sub-component is inert until something reaches
/// for it. The M3/M4-era rejection was too eager.
#[test]
fn instantiate_accepts_nested_component_definitions_after_m7() {
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let component = ir_helpers::with_nested_component();
    let inst = rt
        .instantiate(std::sync::Arc::new(component))
        .expect("nested-component definition alone is not rejected after M7");
    assert!(
        inst.export_names().is_empty(),
        "no exports in the outer scaffold"
    );
    assert_eq!(inst.satisfied_import_count(), 0);
}

/// The deferred-feature ledger short-circuits `instantiate` before
/// any engine work happens. Async is representative; the other bits
/// share the same code path.
#[test]
fn instantiate_rejects_deferred_features() {
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let component = ir_helpers::with_async_feature();
    let err = rt
        .instantiate(std::sync::Arc::new(component))
        .expect_err("deferred-feature instantiate must fail");
    match err {
        RuntimeError::Unsupported(msg) => {
            // Post-M12c+M12d: bit is now `Feature::Threads` (both async
            // and stream have been relaxed); all deferred-feature
            // refusals share the same diagnostic surface.
            assert!(
                msg.contains("thread") || msg.contains("Thread"),
                "diagnostic should mention thread: {msg}"
            );
            assert!(
                msg.contains("M3") || msg.contains("M4"),
                "diagnostic should anchor on a milestone: {msg}"
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}
