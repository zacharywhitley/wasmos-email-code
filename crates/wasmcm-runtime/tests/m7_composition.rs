//! Milestone-7 exit-criterion integration tests — synchronous
//! composition surface.
//!
//! Covers the M7 API surface without depending on a fixture that
//! actually threads a cross-component call through core Wasm (which
//! is deferred behind the dispatcher-callback adapter wiring; see
//! [`wasmcm_runtime::Runtime::instantiate_with_imports`] deferred
//! notes for the full list).
//!
//! What we check here:
//!
//! 1. Nested-component *definitions* are no longer rejected at
//!    instantiate time (relaxation of the M4-era gate).
//! 2. A component that declares a component-level import lands as
//!    [`RuntimeError::UnsatisfiedImport`] through the plain
//!    `instantiate` path.
//! 3. The same component becomes instantiable through
//!    `instantiate_with_imports` when the caller supplies an
//!    [`ImportedInstance`] whose exports match the declared import
//!    by name (validated against the 01-scalar fixture as a source
//!    of a real, exportable func).
//! 4. Component-instance *instantiation* (nested-component
//!    `instantiate` entry) remains `Unsupported` at M7, with a
//!    diagnostic anchoring on the dispatcher deferral.

use std::collections::BTreeMap;
use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_ir::instances::{Origin, ResolvedRef};
use wasmcm_ir::{
    Component, ExternAttribute, ExternName, ExternType, FuncType, Import, PrimValType, TypeBound,
    TypeDef, TypeIdx, ValType,
};
use wasmcm_runtime::{
    HostCallbackDispatch, HostProviderId, ImportedInstance, Runtime, RuntimeError,
};

fn fixture_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates parent")
        .parent()
        .expect("workspace root")
        .join("tests/fixtures")
        .join(name)
        .join("component.wasm")
}

/// Build a `FuncType` for `add(a: u32, b: u32) -> u32`.
fn add_u32_func_ty(strings: &mut wasmcm_ir::StringTable) -> FuncType {
    let a = strings.intern("a");
    let b = strings.intern("b");
    FuncType {
        params: Box::from([
            (a, ValType::Prim(PrimValType::U32)),
            (b, ValType::Prim(PrimValType::U32)),
        ]),
        result: Some(ValType::Prim(PrimValType::U32)),
        is_async: false,
    }
}

/// Build a synthetic outer component that declares one component-
/// level func import called "add" with signature `(u32, u32) -> u32`
/// and nothing else. Exists purely to exercise
/// `instantiate_with_imports`.
fn outer_with_add_import() -> Component {
    let mut c = Component::empty(0);
    let func_ty = add_u32_func_ty(&mut c.strings);
    c.types.push(TypeDef::Func(func_ty));
    // types_by_idx[0] -> Definition(0) so the extern's TypeIdx(0)
    // resolves back to the functy we just pushed.
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    // One component-level import called "add".
    c.imports.push(Import {
        name: ExternName {
            name: "add".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Func(TypeIdx(0)),
    });
    // funcs[0] entered by the import.
    c.funcs.push(ResolvedRef::new(Origin::Import(0)));
    c
}

/// Build a synthetic outer component that declares a nested
/// component-instance definition (kind: instantiate a nested
/// component). Used to prove the "component-instance instantiation"
/// path is still `Unsupported` at M7.
fn outer_with_component_instance() -> Component {
    let mut c = Component::empty(0);
    // A definitionally-empty nested component sitting in the graph.
    c.components.push(Arc::new(Component::empty(0)));
    // Attempt to instantiate it with no args.
    c.component_instances
        .push(wasmcm_ir::ComponentInstance::Instantiate {
            component: wasmcm_ir::ComponentIdx(0),
            args: Box::from([] as [wasmcm_ir::ComponentInstantiateArg; 0]),
        });
    c
}

#[test]
fn nested_component_definition_is_no_longer_a_bind_time_error() {
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let mut outer = Component::empty(0);
    outer.components.push(Arc::new(Component::empty(0)));
    // No component_instances — just a bare definition sitting in the
    // graph. This must instantiate cleanly.
    let inst = rt
        .instantiate(Arc::new(outer))
        .expect("nested definition alone is fine at M7");
    assert!(inst.export_names().is_empty());
    assert_eq!(inst.satisfied_import_count(), 0);
}

#[test]
fn plain_instantiate_rejects_component_with_imports_via_unsatisfied_import() {
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let outer = outer_with_add_import();
    let err = rt
        .instantiate(Arc::new(outer))
        .expect_err("component-level import must be satisfied");
    match err {
        RuntimeError::UnsatisfiedImport { name } => {
            assert_eq!(name, "add", "unsatisfied import name flows through");
        }
        other => panic!("expected UnsatisfiedImport, got {other:?}"),
    }
}

#[test]
fn instantiate_with_imports_satisfies_a_func_import_from_a_sibling_instance() {
    // Bring up 01-scalar as the *source* instance — it exports
    // `add(u32, u32) -> u32`, which is exactly what our synthetic
    // outer imports.
    let src_bytes = std::fs::read(fixture_path("01-scalar")).expect("read 01-scalar");
    let src_component = wasmcm_parser::parse(&src_bytes).expect("parse 01-scalar");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let mut source_instance = rt
        .instantiate(Arc::new(src_component))
        .expect("instantiate 01-scalar");
    assert!(
        source_instance.export_names().contains(&"add"),
        "01-scalar must export 'add' for this test to be meaningful"
    );

    // Now instantiate the outer synthetic component, satisfying its
    // "add" import from the 01-scalar instance.
    let outer = outer_with_add_import();
    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        "add".into(),
        ImportedInstance::Instance {
            instance: &mut source_instance,
        },
    );
    let outer_instance = rt
        .instantiate_with_imports(Arc::new(outer), imports)
        .expect("outer instantiates when its 'add' import is provided");
    assert_eq!(outer_instance.satisfied_import_count(), 1);
    assert_eq!(outer_instance.satisfied_import_names(), vec!["add"]);
    // No canon-lift exports; the outer is a proxy scaffold in this
    // slice.
    assert!(outer_instance.export_names().is_empty());
}

#[test]
fn instantiate_with_imports_reports_missing_export_on_the_source_instance() {
    // 01-scalar exports "add" — importing a *different* name from it
    // must fail even if the caller wires it up under the wrong name.
    let src_bytes = std::fs::read(fixture_path("01-scalar")).expect("read 01-scalar");
    let src_component = wasmcm_parser::parse(&src_bytes).expect("parse 01-scalar");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let mut source_instance = rt
        .instantiate(Arc::new(src_component))
        .expect("instantiate 01-scalar");

    // Build an outer that imports "not-add" — a name 01-scalar does
    // not export.
    let mut c = Component::empty(0);
    let func_ty = add_u32_func_ty(&mut c.strings);
    c.types.push(TypeDef::Func(func_ty));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    c.imports.push(Import {
        name: ExternName {
            name: "not-add".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Func(TypeIdx(0)),
    });
    c.funcs.push(ResolvedRef::new(Origin::Import(0)));

    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        "not-add".into(),
        ImportedInstance::Instance {
            instance: &mut source_instance,
        },
    );
    let err = rt
        .instantiate_with_imports(Arc::new(c), imports)
        .expect_err("mismatched export name must fail cleanly");
    match err {
        RuntimeError::ImportedExportMissing {
            import_name,
            export_name,
        } => {
            assert_eq!(import_name, "not-add");
            assert_eq!(export_name, "not-add");
        }
        other => panic!("expected ImportedExportMissing, got {other:?}"),
    }
}

#[test]
fn spurious_extra_import_in_map_surfaces_as_unsupported() {
    let src_bytes = std::fs::read(fixture_path("01-scalar")).expect("read 01-scalar");
    let src_component = wasmcm_parser::parse(&src_bytes).expect("parse 01-scalar");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let mut source_instance = rt
        .instantiate(Arc::new(src_component))
        .expect("instantiate 01-scalar");

    // Outer declares no imports. Caller supplies one anyway — that
    // is a silent-typo guard that must surface as Unsupported.
    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        "unexpected".into(),
        ImportedInstance::Instance {
            instance: &mut source_instance,
        },
    );
    let outer = Component::empty(0);
    let err = rt
        .instantiate_with_imports(Arc::new(outer), imports)
        .expect_err("extra import must fail cleanly");
    match err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("unexpected"),
                "diagnostic should name the spurious import: {msg}"
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

#[test]
fn component_instance_instantiation_of_empty_nested_component_succeeds() {
    // M7 closed: a nested-component `instantiate` entry with no args
    // pointing at an empty (import-less, export-less) nested component
    // is now materialised as a bare [`RuntimeInstance`] on the outer's
    // `nested_instances` list. Nothing to re-export up to the outer,
    // so the outer's own export map stays empty.
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let outer = outer_with_component_instance();
    let inst = rt
        .instantiate(Arc::new(outer))
        .expect("empty nested-component instantiation must succeed at M7 close");
    assert!(inst.export_names().is_empty());
}

// ---------------------------------------------------------------------
// Real hand-authored composition fixture (13-composition).
//
// Structure: outer wraps a `$producer` and a `$consumer` nested
// component. The outer instantiates the producer, aliases its exported
// `greet` up to the outer's func space, then instantiates the consumer
// with `(with "greet" (func $greet))` to satisfy the consumer's
// component-level import. The consumer's `use-greet` export is aliased
// up and re-exported at the top. See the fixture's `source.wat` for
// details.
//
// The fixture is a *real* composed component: `wasmparser` accepts it,
// wasmtime's Component API instantiates and runs it (returning
// `Str("world")` for `use-greet()` — that's the observable string the
// consumer's own core func lays out; the greet-through-consumer path
// intentionally does not canon-lower + call greet, so this fixture
// isolates the composition-wiring surface without also depending on
// cross-component canon-lower plumbing that a follow-on round will add).
//
// M7 close: the wasmcm runtime now materialises the two nested
// component instances, resolves the outer alias chain (producer's
// `greet` -> consumer's `greet` import; consumer's `use-greet` ->
// outer's re-exported `use-greet`), and dispatches `use-greet` through
// the consumer's own canon lift. `composition_fixture_use_greet_returns_world`
// asserts the end-to-end result.
// ---------------------------------------------------------------------

#[test]
fn composition_fixture_wiring_is_recognised() {
    // Sanity: the fixture really is a two-nested-component composition
    // with an inner component-level import satisfied via `instantiate`
    // — this test guards against a fixture regeneration that would
    // silently change the shape being exercised end-to-end below.
    let bytes = std::fs::read(fixture_path("13-composition"))
        .expect("read tests/fixtures/13-composition/component.wasm");
    let component =
        wasmcm_parser::parse(&bytes).expect("parse 13-composition (wasmparser accepts it too)");
    assert_eq!(
        component.components.len(),
        2,
        "13-composition should declare exactly two nested components (producer, consumer)"
    );
    assert_eq!(
        component.component_instances.len(),
        2,
        "13-composition should instantiate both nested components once"
    );
    assert_eq!(
        component.exports.len(),
        1,
        "13-composition should re-export exactly one component-level func (use-greet)"
    );
}

#[test]
fn composition_fixture_use_greet_returns_world() {
    // End-state assertion for M7's exit criterion, held behind
    // `#[ignore]` until the runtime wires cross-component composition.
    //
    // The wasmtime Component API already runs this fixture and returns
    // `Str("world")` for `use-greet()` — the wasmcm runtime must reach
    // the same result once its composition path is in place.
    let bytes = std::fs::read(fixture_path("13-composition"))
        .expect("read tests/fixtures/13-composition/component.wasm");
    let component = wasmcm_parser::parse(&bytes).expect("parse 13-composition");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(Arc::new(component))
        .expect("instantiate 13-composition end-to-end");
    assert!(
        inst.export_names().contains(&"use-greet"),
        "composition must expose the re-exported use-greet func"
    );
    let results = inst
        .call_export(rt.engine_mut(), "use-greet", &[])
        .expect("call use-greet through the composed instance");
    assert_eq!(results.len(), 1);
    match &results[0] {
        wasmcm_canonical::ComponentValue::Str(s) => {
            assert_eq!(s, "world", "consumer's use-greet returns \"world\"");
        }
        other => panic!("expected ComponentValue::Str, got {other:?}"),
    }
    // Both nested lifts declare a post-return opt — driving use-greet
    // through the outer should fire the consumer's post-return exactly
    // once (M5 semantics preserved across composition).
    assert_eq!(
        inst.post_return_invocation_count(),
        1,
        "consumer's post-return should fire once per use-greet call"
    );
    assert!(
        inst.pending_post_return().is_none(),
        "automatic-mode composition must leave no post-return debt"
    );
}

// ---------------------------------------------------------------------
// Wall 2 (full-sandwich): ImportedInstance::HostCallback.
//
// The classic M7 `Instance` flavour satisfies a component-level import
// from another RuntimeInstance. Wall 2 adds a `HostCallback` flavour
// that lets a host-supplied dispatcher stand in for the imported
// interface — critical for the JVM-side sandwich, where the satisfier
// lives on the Java side and cannot be represented as a RuntimeInstance.
//
// These tests exercise the validation + diary threading for the new
// arm. The canon-lower ⇒ callback dispatch chain that would actually
// invoke the closure at runtime is deferred alongside the
// core-instance-instantiate-args + resolve_core_func-Origin::Canon gaps
// — see the ImportedInstance doc-comment for the ceiling.
// ---------------------------------------------------------------------

/// Build a synthetic outer component that declares one component-
/// level *instance* import called "wasip2:host/primitives" with a
/// nominally empty instance-type. Exists to exercise the HostCallback
/// arm's acceptance of instance-typed component imports (the shape
/// the sandwich actually uses).
fn outer_with_host_primitives_instance_import() -> Component {
    let mut c = Component::empty(0);
    // An instance-type is a TypeDef::Instance backed by an empty
    // export list — the runtime does not walk into it at validation
    // time when the slot is a HostCallback (the callback owns the
    // shape opaquely). Every field is Default-safe.
    let inst_ty = wasmcm_ir::InstanceTypeBody {
        decls: Box::from([] as [wasmcm_ir::InstanceTypeDecl; 0]),
    };
    c.types.push(TypeDef::Instance(inst_ty));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    c.imports.push(Import {
        name: ExternName {
            name: "wasip2:host/primitives".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(0)),
    });
    // instance-space[0] is the import.
    c.instances_by_idx
        .push(ResolvedRef::new(Origin::Import(0)));
    c
}

#[test]
fn instantiate_with_imports_accepts_host_callback_for_func_import() {
    // Basic acceptance: a component with a component-level FUNC
    // import can be satisfied by a HostCallback slot, and the diary
    // records the provider id + dispatcher back-lookup.
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let outer = outer_with_add_import();
    let dispatch: HostCallbackDispatch = std::sync::Arc::new(
        |_func_idx: u32, _args: &[wasmcm_canonical::ComponentValue]| {
            Ok(vec![wasmcm_canonical::ComponentValue::U32(42)])
        },
    );
    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        "add".into(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(7),
            num_funcs: 1,
            dispatch: std::sync::Arc::clone(&dispatch),
        memory: None,
        },
    );
    let outer_instance = rt
        .instantiate_with_imports(Arc::new(outer), imports)
        .expect("HostCallback satisfies a func-typed import");
    assert_eq!(outer_instance.satisfied_import_count(), 1);
    assert_eq!(outer_instance.satisfied_import_names(), vec!["add"]);
    assert_eq!(
        outer_instance.satisfied_import_provider_id("add"),
        Some(HostProviderId(7)),
        "provider id flows into the diary"
    );
    assert!(
        outer_instance.host_callback_dispatch("add").is_some(),
        "dispatcher is stored on the RuntimeInstance for later dispatch"
    );
    // A never-registered name resolves to None on both accessors.
    assert!(outer_instance
        .satisfied_import_provider_id("bogus")
        .is_none());
    assert!(outer_instance.host_callback_dispatch("bogus").is_none());
}

#[test]
fn instantiate_with_imports_accepts_host_callback_for_instance_import() {
    // The sandwich actually threads an *instance*-typed import (the
    // wasip2:host/primitives interface) — Wall 2 must accept that
    // shape when the slot is a HostCallback. The classic Instance
    // flavour still rejects instance-typed imports (no interface
    // -level export view surfaced), so the two arms diverge here.
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let outer = outer_with_host_primitives_instance_import();
    let dispatch: HostCallbackDispatch = std::sync::Arc::new(
        |_func_idx: u32, _args: &[wasmcm_canonical::ComponentValue]| {
            Ok(vec![wasmcm_canonical::ComponentValue::U64(99)])
        },
    );
    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        "wasip2:host/primitives".into(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(1),
            num_funcs: 4,
            dispatch,
        memory: None,
        },
    );
    let outer_instance = rt
        .instantiate_with_imports(Arc::new(outer), imports)
        .expect("HostCallback satisfies an instance-typed import");
    assert_eq!(
        outer_instance.satisfied_import_provider_id("wasip2:host/primitives"),
        Some(HostProviderId(1))
    );
}

#[test]
fn host_callback_dispatch_closure_is_invocable() {
    // Prove the Arc-cloned closure the runtime stores on the diary is
    // actually invocable — this guards against accidentally storing a
    // moved / dropped closure. Uses a shared counter to observe the
    // call happens; the runtime never invokes the closure itself at
    // Wall 2 (canon-lower dispatch remains deferred), so the caller
    // has to drive it to verify the wiring.
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let outer = outer_with_add_import();
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let calls_for_closure = std::sync::Arc::clone(&calls);
    let dispatch: HostCallbackDispatch = std::sync::Arc::new(
        move |func_idx: u32, args: &[wasmcm_canonical::ComponentValue]| {
            calls_for_closure.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            assert_eq!(func_idx, 0);
            assert_eq!(args.len(), 2);
            Ok(vec![wasmcm_canonical::ComponentValue::U32(11)])
        },
    );
    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        "add".into(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(3),
            num_funcs: 1,
            dispatch,
        memory: None,
        },
    );
    let inst = rt
        .instantiate_with_imports(Arc::new(outer), imports)
        .expect("host callback instantiate ok");
    let dispatcher = inst.host_callback_dispatch("add").expect("registered");
    let out = dispatcher(
        0,
        &[
            wasmcm_canonical::ComponentValue::U32(1),
            wasmcm_canonical::ComponentValue::U32(2),
        ],
    )
    .expect("dispatch ok");
    assert_eq!(out.len(), 1);
    assert!(matches!(
        out[0],
        wasmcm_canonical::ComponentValue::U32(11)
    ));
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::Relaxed),
        1,
        "closure fired exactly once"
    );
}

#[test]
fn host_callback_still_rejects_unsupported_extern_types() {
    // A component-level import whose extern-type isn't func or
    // instance (e.g. a value import) still lands as Unsupported even
    // when the slot is a HostCallback — the runtime hasn't wired
    // value / component / core-module / type imports for either arm.
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);

    let mut c = Component::empty(0);
    c.types
        .push(TypeDef::Defined(wasmcm_ir::DefValType::Prim(
            PrimValType::U32,
        )));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    c.imports.push(Import {
        name: ExternName {
            name: "some-value".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Value(wasmcm_ir::ValueBound::Type(ValType::Prim(PrimValType::U32))),
    });

    let dispatch: HostCallbackDispatch = std::sync::Arc::new(|_, _| Ok(vec![]));
    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        "some-value".into(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(0),
            num_funcs: 0,
            dispatch,
        memory: None,
        },
    );
    let err = rt
        .instantiate_with_imports(Arc::new(c), imports)
        .expect_err("value-typed imports still Unsupported");
    match err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("extern-type"),
                "diagnostic should name the offending arm: {msg}"
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

/// Build a component that declares a single extern-type import — the shape
/// `cargo component build` emits from any world-level `use <iface>.{<type>}`
/// clause (e.g. girder's `wit/actor.wit` `world turn-actor { use types.{message}; ... }`
/// which becomes `(import "message" (type (eq TypeIdx(_))))` in the wire).
///
/// The imported type points at type index 0, which is defined as `u32` — a
/// stand-in for whatever concrete type the source interface exports. The
/// runtime only cares about the identity check, not the underlying shape.
fn outer_with_extern_type_import() -> Component {
    let mut c = Component::empty(0);
    c.types
        .push(TypeDef::Defined(wasmcm_ir::DefValType::Prim(
            PrimValType::U32,
        )));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    c.imports.push(Import {
        name: ExternName {
            name: "message".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Type(TypeBound::Eq(TypeIdx(0))),
    });
    c
}

/// Extern-type imports are identity-only — they need no runtime handle
/// from the caller. Callers may omit them from the `imports` map entirely;
/// the runtime auto-satisfies. This is the ergonomic default: a downstream
/// harness (the runtime-guest at
/// `crates/wasmcm-runtime-guest/src/exports.rs`) that only receives caller-
/// supplied bindings from its byte-frame doesn't need to synthesize stub
/// entries for the `(type (eq _))` imports `cargo component build` emits.
#[test]
fn extern_type_import_auto_satisfied_when_caller_omits() {
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let c = outer_with_extern_type_import();
    let imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    // The component has zero core modules + zero component instances, so
    // instantiation returns the empty RuntimeInstance shell without doing
    // any real linking work — but validate_ref_imports still runs, which
    // is the arm we're exercising.
    rt.instantiate_with_imports(Arc::new(c), imports)
        .expect("extern-type import must auto-satisfy when the caller omits it");
}

/// Companion: a caller that DOES supply a HostCallback slot for an
/// extern-type import (e.g. because it uniformly registers a slot per
/// declared import — the runtime-guest harness does exactly this) is
/// accepted so long as the slot's `num_funcs` is zero. Types declare no
/// functions to dispatch, and rejecting a well-formed zero-function stub
/// would force downstream harnesses to special-case the type shape.
#[test]
fn extern_type_import_accepts_zero_func_host_callback() {
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let c = outer_with_extern_type_import();
    let dispatch: HostCallbackDispatch = std::sync::Arc::new(|_, _| Ok(vec![]));
    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        "message".into(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(0),
            num_funcs: 0,
            dispatch,
            memory: None,
        },
    );
    rt.instantiate_with_imports(Arc::new(c), imports)
        .expect("extern-type import must accept a zero-func HostCallback stub");
}

/// Negative: a non-zero function count on a HostCallback wired to an
/// extern-type import is an API mistake worth surfacing — extern-type
/// imports have no functions the callback could ever dispatch to.
#[test]
fn extern_type_import_rejects_nonzero_func_host_callback() {
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    let c = outer_with_extern_type_import();
    let dispatch: HostCallbackDispatch = std::sync::Arc::new(|_, _| Ok(vec![]));
    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        "message".into(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(0),
            num_funcs: 3, // wrong: types have no funcs
            dispatch,
            memory: None,
        },
    );
    let err = rt
        .instantiate_with_imports(Arc::new(c), imports)
        .expect_err("num_funcs > 0 on a Type import must be rejected");
    match err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("num_funcs = 3"),
                "diagnostic should name the offending count: {msg}"
            );
            assert!(
                msg.contains("extern-type"),
                "diagnostic should name the offending arm: {msg}"
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}
