//! Milestone-4 exit-criterion integration test.
//!
//! Threads the workspace's real dependency stack — parser → IR →
//! runtime → wasmtime-core adapter — through fixtures whose
//! signatures exceed the M3 scalar surface but land inside the M4
//! scope:
//!
//! - `tests/fixtures/03-string-in/component.wasm` — `log(msg: string)`
//!   exercises the flat-mode string lower (encode → realloc →
//!   memory_write → pass (ptr, tagged) as two i32 flat slots).
//! - `tests/fixtures/05-list/component.wasm` — `sum(xs: list<u32>) ->
//!   u32` exercises the flat-mode list lower (realloc a payload
//!   region, store_scalar each element via the engine, pass (ptr,
//!   count) as two i32 flat slots), plus a scalar flat-lift on the
//!   result.
//! - `tests/fixtures/07-tuple/component.wasm` — `swap(t: tuple<u32,
//!   string>) -> tuple<string, u32>` exercises the flat-mode tuple
//!   lower on params plus the memory-mode result path: the result's
//!   flat length (3) exceeds [`wasmcm_canonical::MAX_FLAT_RESULTS`]
//!   (1), so the core func returns a single i32 pointer and the
//!   runtime loads the packed tuple at that address.
//!
//! All three fixtures declare `(memory)` + `(realloc)` canon opts.
//! The M3 runtime silently discarded these; M4 resolves them at bind
//! time (P0 #7) and honours them at call time. The tests only assert
//! call-succeeds + call-returns-a-well-typed-shape properties —
//! the fixture's core funcs are stubs (they return zero or `nop`),
//! so the *values* observed reflect what's already at address 0 in
//! guest memory (zero-init unless the args wrote there first).
//!
//! # 06-record is deliberately absent
//!
//! `06-record` declares `translate(p: point) -> point` where `point`
//! is a component-level type-export (`(export "point" (type $point))`).
//! Type exports introduce an implicit alias into the type index space
//! that the current parser does not push into `types_by_idx`. The
//! downstream `canon lift` references that missing index and its
//! `ty: TypeIdx` resolves to the wrong `TypeDef`, so `Runtime::
//! instantiate` refuses the bind with an `Unsupported` diagnostic.
//! That's a parser IR-consistency issue orthogonal to M4 and outside
//! this milestone's scope. When the parser grows the export-driven
//! index handling, `06-record` will drop into this same test with
//! no runtime changes.

use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_parser::parse;
use wasmcm_runtime::Runtime;

fn fixture_bytes(name: &str) -> Vec<u8> {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let path = std::path::PathBuf::from(manifest_dir)
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .join("tests")
        .join("fixtures")
        .join(name)
        .join("component.wasm");
    std::fs::read(&path)
        .unwrap_or_else(|e| panic!("failed to read fixture {}: {e}", path.display()))
}

/// `03-string-in`: `log(msg: string)`. The runtime resolves the canon
/// opts (memory + realloc), lowers "hello" into a (ptr, len) pair
/// after calling realloc, and dispatches through `engine.call`. The
/// guest's core `log` is a `nop` — we only assert the call sequence
/// succeeds without a panic or an `Unsupported`.
#[test]
fn string_in_log_call_succeeds() {
    let bytes = fixture_bytes("03-string-in");
    let component = parse(&bytes).expect("03-string-in parses cleanly");

    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(Arc::new(component))
        .expect("03-string-in instantiates (canon opts resolved at bind time)");

    let names = inst.export_names();
    assert!(
        names.contains(&"log"),
        "03-string-in must expose the 'log' export; got {names:?}"
    );

    let out = inst
        .call_export(
            rt.engine_mut(),
            "log",
            &[ComponentValue::Str("hello".into())],
        )
        .expect("log(\"hello\") must succeed end-to-end");
    assert!(
        out.is_empty(),
        "log has no result; got {n} values",
        n = out.len()
    );
}

/// `05-list`: `sum(xs: list<u32>) -> u32`. Params flat is `[i32,
/// i32]` (ptr + count), well under `MAX_FLAT_PARAMS`. Result is `u32`
/// (1 flat slot). Exercises the list-lower path: encode → realloc a
/// payload region → `memory_write` each element → pass (ptr, count)
/// on the flat wire. The stub returns `i32.const 0`, so the lifted
/// result is `U32(0)` regardless of input.
#[test]
fn list_sum_call_succeeds() {
    let bytes = fixture_bytes("05-list");
    let component = parse(&bytes).expect("05-list parses cleanly");

    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(Arc::new(component))
        .expect("05-list instantiates (canon opts resolved at bind time)");

    let names = inst.export_names();
    assert!(
        names.contains(&"sum"),
        "05-list must expose the 'sum' export; got {names:?}"
    );

    let list = ComponentValue::List(vec![
        ComponentValue::U32(1),
        ComponentValue::U32(2),
        ComponentValue::U32(3),
    ]);
    let out = inst
        .call_export(rt.engine_mut(), "sum", &[list])
        .expect("sum([1, 2, 3]) must succeed end-to-end");
    assert_eq!(out.len(), 1, "sum returns exactly one component value");
    match &out[0] {
        ComponentValue::U32(v) => assert_eq!(
            *v, 0,
            "stub returns i32.const 0 → lifted to U32(0)"
        ),
        other => panic!("expected U32 result, got {other:?}"),
    }
}

/// `07-tuple`: `swap(t: tuple<u32, string>) -> tuple<string, u32>`.
/// Params flat is `[i32, i32, i32]` (u32 + string ptr + string len) —
/// under MAX_FLAT_PARAMS(16), so flat mode. Results flat is 3 slots,
/// which exceeds MAX_FLAT_RESULTS(1) → **memory mode**: the core
/// func returns a single i32 pointer and the runtime loads the
/// packed tuple at that address.
///
/// The fixture's stub `cabi_realloc` returns `i32.const 0`, so every
/// allocation collides at address 0. To keep the memory-mode result
/// path deterministic across the collision (and to avoid a bogus
/// string-pointer read past the end of the 1-page memory), we pass
/// an empty string on the arg side — the empty-string branch in
/// [`crate::marshal`] skips realloc entirely and writes nothing.
/// The stub then returns pointer 0, we read (str_ptr=0, tagged=0,
/// u32=0) out of freshly zero-init memory, and get back
/// `Tuple(Str(""), U32(0))`. The **shape** is what this test locks
/// in — the values will surface as diffs the moment the stub is
/// replaced with a real implementation.
#[test]
fn tuple_swap_memory_result_shape() {
    let bytes = fixture_bytes("07-tuple");
    let component = parse(&bytes).expect("07-tuple parses cleanly");

    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(Arc::new(component))
        .expect("07-tuple instantiates (canon opts resolved at bind time)");

    let names = inst.export_names();
    assert!(
        names.contains(&"swap"),
        "07-tuple must expose the 'swap' export; got {names:?}"
    );

    let arg = ComponentValue::Tuple(vec![
        ComponentValue::U32(42),
        ComponentValue::Str(String::new()),
    ]);
    let out = inst
        .call_export(rt.engine_mut(), "swap", &[arg])
        .expect("swap((42, \"\")) must succeed end-to-end");
    assert_eq!(out.len(), 1, "swap returns exactly one component value");
    match &out[0] {
        ComponentValue::Tuple(elements) => {
            assert_eq!(elements.len(), 2, "swap's result tuple has two elements");
            match &elements[0] {
                ComponentValue::Str(s) => assert_eq!(
                    s.as_str(),
                    "",
                    "stub returns pointer 0 → memory[0..8] is zero → empty string",
                ),
                other => panic!("expected Str element 0, got {other:?}"),
            }
            match &elements[1] {
                ComponentValue::U32(v) => assert_eq!(
                    *v, 0,
                    "stub returns pointer 0 → memory[8..12] is zero → U32(0)",
                ),
                other => panic!("expected U32 element 1, got {other:?}"),
            }
        }
        other => panic!("expected Tuple result, got {other:?}"),
    }
}
