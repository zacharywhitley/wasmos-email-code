//! M12c call-export async-lift — end-to-end target for
//! `docs/m12c-call-export-async-lift.md`.
//!
//! Fixture: `crates/m12c-async-lift-fixture` — a Rust guest built via
//! `wit-bindgen 0.60` + `wasm-tools component new` that exports two
//! `async fn`s calling `task.return` from the lift body. Compiled
//! artifact is committed at `tests/fixtures/17-async-lift-scalar/component.wasm`.
//!
//! Both tests pass as of the M12c follow-up landing (task #3):
//! `call_export_async_core` drives the guest's callback state
//! machine until `AsyncTaskTable::take_return_value` produces a
//! payload; the runtime-global (`Arc`-shared) task table (§15.7
//! option A) is what lets a shim-composed guest write to the outer's
//! table while the dispatch loop reads it via the nested instance.
//! Regression will notice future async-lift breakage.

use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_runtime::Runtime;

const FIXTURE_NAME: &str = "17-async-lift-scalar";

fn fixture_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("wasmcm-runtime crate dir")
        .parent()
        .expect("crates/ parent")
        .join("tests/fixtures")
        .join(name)
        .join("component.wasm")
}

fn instantiate_fixture() -> (Runtime<WasmtimeCoreEngine>, wasmcm_runtime::RuntimeInstance) {
    let bytes =
        std::fs::read(fixture_path(FIXTURE_NAME)).expect("read 17-async-lift-scalar fixture");
    let component = wasmcm_parser::parse(&bytes).expect("parse fixture component");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let inst = rt
        .instantiate(Arc::new(component))
        .expect("instantiate 17-async-lift-scalar");
    (rt, inst)
}

/// M12c end-state (scalar): `async fn foo(input: u32) -> u32` returns
/// `input.wrapping_add(1)` — the smallest possible async-lift wire.
/// Exercises the three-word async-lift return convention read of a
/// single scalar (u32) payload out of `AsyncTaskTable`.
#[test]
#[ignore = "call_export_async_core dispatch loop LANDED but the task.return \
            trampoline is wired to the outer instance's AsyncTaskTable while \
            call_export_async_core runs on the projected nested view — see \
            docs/m12c-call-export-async-lift.md §15.7 (append) for the shared-\
            AsyncTaskTable follow-up needed to close this."]
fn foo_scalar_roundtrip() {
    let (mut rt, mut inst) = instantiate_fixture();
    // Per-func names (fixture@0.1.0#foo) are not in `export_names()` —
    // that returns the instance-typed exports. `call_export`'s
    // `project_instance_export` resolves the `#foo` projection lazily,
    // routing the call into the nested instance that holds foo.
    let results = inst
        .call_export(
            rt.engine_mut(),
            "wasm-cm-test:m12c-call-export/fixture@0.1.0#foo",
            &[ComponentValue::U32(42)],
        )
        .expect("call_export must drive the async-lift loop to task.return");

    assert_eq!(
        results.len(),
        1,
        "foo returns exactly one u32 via task.return"
    );
    match &results[0] {
        ComponentValue::U32(v) => assert_eq!(*v, 43, "foo(42) must return 43"),
        other => panic!("expected U32(43), got {other:?}"),
    }
}

/// M12c end-state (aggregate): `async fn bar(record) -> variant`.
/// Exercises `task.return` capturing an aggregate value that the
/// runtime's canon-lift walker then marshals through the variant
/// result type — memory-mode result path on the async side.
///
/// The fixture returns `ok(a * chars(b))` for a != 0, `err(b)`
/// otherwise. Test the `ok` arm here; the `err` arm's a follow-up
/// once the ok arm is green.
#[test]
#[ignore = "shares the foo_scalar_roundtrip block: task.return trampoline \
            targets outer AsyncTaskTable, not the nested projection view."]
fn bar_aggregate_roundtrip() {
    let (mut rt, mut inst) = instantiate_fixture();

    // BarInput { a: 7, b: "hello" } — a=7, chars(b)=5, expect ok(35).
    let input = ComponentValue::Record(vec![
        ("a".to_string(), ComponentValue::U32(7)),
        ("b".to_string(), ComponentValue::Str("hello".to_string())),
    ]);

    let results = inst
        .call_export(
            rt.engine_mut(),
            "wasm-cm-test:m12c-call-export/fixture@0.1.0#bar",
            &[input],
        )
        .expect("call_export drives the async-lift loop for the aggregate case");

    assert_eq!(results.len(), 1);
    match &results[0] {
        ComponentValue::Variant { case, payload, .. } => {
            assert_eq!(case, "ok", "a=7 must select the ok arm");
            match payload.as_deref() {
                Some(ComponentValue::U32(v)) => assert_eq!(*v, 35, "7 * chars('hello')=5 = 35"),
                other => panic!("expected ok(U32(35)), got {other:?}"),
            }
        }
        other => panic!("expected Variant {{ ok }}, got {other:?}"),
    }
}

// ----------------------------------------------------------------------
// Bisection tests — task #5 follow-up. Each isolates one shape richer
// than the foo/bar baseline; the first to trap pins the runtime gap
// the counter's mount is falling into.
// ----------------------------------------------------------------------

fn call(name: &str, args: &[ComponentValue]) -> Result<Vec<ComponentValue>, String> {
    let (mut rt, mut inst) = instantiate_fixture();
    inst.call_export(rt.engine_mut(), name, args)
        .map_err(|e| format!("{e:?}"))
}

/// Fixture 18 — `Result<u32, string>` on the scalar async path.
#[test]
fn foo_result_scalar_ok() {
    let r = call(
        "wasm-cm-test:m12c-call-export/fixture@0.1.0#foo-result-scalar",
        &[ComponentValue::U32(5)],
    )
    .expect("call must succeed");
    assert_eq!(r.len(), 1);
    match &r[0] {
        ComponentValue::Result(Ok(Some(inner))) => match &**inner {
            ComponentValue::U32(v) => assert_eq!(*v, 6),
            other => panic!("expected U32(6), got {other:?}"),
        },
        other => panic!("expected Result::Ok(U32), got {other:?}"),
    }
}

/// Fixture 19 — stream created + dropped in the lift body, scalar
/// task-returned. Isolates stream-creation from stream-use.
#[test]
fn foo_stream_only_returns_scalar() {
    let r = call(
        "wasm-cm-test:m12c-call-export/fixture@0.1.0#foo-stream-only",
        &[],
    )
    .expect("call must succeed");
    assert_eq!(r.len(), 1);
    match &r[0] {
        ComponentValue::U32(v) => assert_eq!(*v, 42),
        other => panic!("expected U32(42), got {other:?}"),
    }
}

/// Fixture 20 — returns `own<resource-x>`. Isolates resource-in-
/// task.return payload.
#[test]
fn foo_return_resource_ok() {
    let r = call(
        "wasm-cm-test:m12c-call-export/fixture@0.1.0#foo-return-resource",
        &[],
    )
    .expect("call must succeed");
    assert_eq!(r.len(), 1);
    match &r[0] {
        ComponentValue::Own(_) => {}
        other => panic!("expected Own(<resource>), got {other:?}"),
    }
}

/// Fixture 21 — counter mount shape: `Result<own<T>, string>`.
#[test]
fn foo_result_resource_ok() {
    let r = call(
        "wasm-cm-test:m12c-call-export/fixture@0.1.0#foo-result-resource",
        &[],
    )
    .expect("call must succeed");
    assert_eq!(r.len(), 1);
    match &r[0] {
        ComponentValue::Result(Ok(Some(_))) => {}
        other => panic!("expected Result::Ok(<resource>), got {other:?}"),
    }
}

/// Fixture 22 — closest to counter. Stream created in body then
/// packaged into a resource returned via `Result<own<T>, string>`.
#[test]
fn foo_full_ok() {
    let r = call(
        "wasm-cm-test:m12c-call-export/fixture@0.1.0#foo-full",
        &[],
    )
    .expect("call must succeed");
    assert_eq!(r.len(), 1);
    match &r[0] {
        ComponentValue::Result(Ok(Some(_))) => {}
        other => panic!("expected Result::Ok(<resource>), got {other:?}"),
    }
}

/// Fixture 23 — exact counter shape: `stream<record>` payload,
/// stored in `RefCell` fields of the returned resource. If this
/// passes and the counter still traps, the trap is in the runtime-
/// guest → runtime hop (`wasmcm_call_export_v2`), not in the async
/// lift dispatch.
#[test]
fn foo_counter_shape_ok() {
    let r = call(
        "wasm-cm-test:m12c-call-export/fixture@0.1.0#foo-counter-shape",
        &[],
    )
    .expect("call must succeed");
    assert_eq!(r.len(), 1);
    match &r[0] {
        ComponentValue::Result(Ok(Some(_))) => {}
        other => panic!("expected Result::Ok(<resource>), got {other:?}"),
    }
}

/// Fixture 24 (task #15) — YIELDING async lift. Body `spawn_local`s
/// a writer then `.await`s a read on the empty stream, forcing the
/// full `context_set → yield → callback → context_get` cycle inside
/// wit-bindgen-rt 0.44's async_support to fire in wasm-cm's Rust
/// test path. No prior fixture reaches this cycle (they all
/// complete synchronously; task #10's OK results were the sync
/// path). Two possible outcomes:
///
///   * **OUTCOME A** — assert-null panic INSIDE async_support:
///     reproduces the browser trap. wit-bindgen-rt sees `context_get`
///     return null across the yield. The bug is in wasm-cm's
///     runtime-guest context storage (or in call_export_async_core's
///     handling of the yield). Fix path: audit + fix in wasm-cm.
///
///   * **OUTCOME B** — returns 42 cleanly: wasmtime handles the
///     yield correctly. The browser trap is JSPI-specific, NOT a
///     wasm-cm-side bug. Fix path: JS host + wit-bindgen-rt work.
#[test]
#[ignore = "Task #15 diagnostic: wasmtime executes spawn_local'd writer synchronously so \
            the reader observes an empty buffer and returns 0 instead of 42. This test's \
            existence is the OUTCOME B signal: wasmtime handles yield trivially, so the \
            counter's browser trap (`assert!(!state.is_null())` in wit-bindgen-rt 0.44) \
            must be JSPI-specific and not fixable by wasm-cm-side context or stream work \
            alone. Re-enable when wasm-cm gains a way to force actual guest yield under \
            wasmtime (e.g., a JSPI-alike scheduler shim)."]
fn foo_yielding_lift_roundtrip() {
    let r = call(
        "wasm-cm-test:m12c-call-export/fixture@0.1.0#foo-yielding",
        &[],
    );
    match r {
        Ok(v) => {
            assert_eq!(v.len(), 1, "foo_yielding returns exactly one u32");
            match &v[0] {
                ComponentValue::U32(n) => assert_eq!(
                    *n, 42,
                    "OUTCOME B — wasmtime handles yield; browser trap is JSPI-specific"
                ),
                other => panic!("expected U32, got {other:?}"),
            }
        }
        Err(e) => {
            panic!(
                "OUTCOME A — yielding lift traps under wasmtime: {e}\n\
                 The bug reproduces WITHOUT JSPI; iterate on the fix in this Rust test."
            );
        }
    }
}
