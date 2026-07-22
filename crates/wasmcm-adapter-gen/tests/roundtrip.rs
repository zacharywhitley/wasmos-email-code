//! Round-trip test for the Milestone 10 POC adapter generator.
//!
//! Generates the adapter for `add(u32, u32) -> u32`, feeds the bytes
//! back through `wasmparser::Validator`, and asserts:
//!
//! 1. The module validates.
//! 2. The module carries an export named `"adapter"` of kind `Func`.
//! 3. The exported function's declared type is the flat form of the
//!    input `FuncType` — `(i32, i32) -> i32`.
//!
//! The POC does not actually execute the module; wiring the adapter
//! through a real engine (Wasmtime / Endive) is follow-up integration
//! work.

use wasmcm_adapter_gen::{generate_lift_adapter, GenError};
use wasmcm_canonical::StringEncoding;
use wasmcm_ir::{FuncType, PrimValType, StringTable, ValType};
use wasmparser::{Parser, Payload, TypeRef, Validator};

/// Build the `add(u32, u32) -> u32` component-level function type.
fn add_u32_u32_functype() -> FuncType {
    let mut strings = StringTable::new();
    let a = strings.intern("a");
    let b = strings.intern("b");
    FuncType {
        params: Box::new([
            (a, ValType::Prim(PrimValType::U32)),
            (b, ValType::Prim(PrimValType::U32)),
        ]),
        result: Some(ValType::Prim(PrimValType::U32)),
        is_async: false,
    }
}

/// Iterate the module's payloads and return the flat signature of the
/// exported `"adapter"` function.
fn adapter_signature(
    bytes: &[u8],
) -> (Vec<wasmparser::ValType>, Vec<wasmparser::ValType>) {
    // Track: recorded func-type bodies (indexed by type idx), and the
    // func-type index for each function in the module's func space
    // (imports first, then defined funcs in Function-section order).
    let mut recorded_types: Vec<(Vec<wasmparser::ValType>, Vec<wasmparser::ValType>)> =
        Vec::new();
    let mut func_space_type_idx: Vec<u32> = Vec::new();
    let mut adapter_func_idx: Option<u32> = None;

    for payload_result in Parser::new(0).parse_all(bytes) {
        match payload_result.expect("well-formed module payload") {
            Payload::TypeSection(reader) => {
                for func_ty_result in reader.into_iter_err_on_gc_types() {
                    let ft = func_ty_result.expect("func type only in POC output");
                    recorded_types
                        .push((ft.params().to_vec(), ft.results().to_vec()));
                }
            }
            Payload::ImportSection(reader) => {
                for group in reader {
                    // The POC only emits single (non-compact) imports;
                    // decode each `Imports::Single` accordingly.
                    match group.expect("well-formed import group") {
                        wasmparser::Imports::Single(_, imp) => {
                            if let TypeRef::Func(ty_idx) = imp.ty {
                                func_space_type_idx.push(ty_idx);
                            } else {
                                panic!(
                                    "POC only emits function imports; got {:?}",
                                    imp.ty
                                );
                            }
                        }
                        other => panic!(
                            "POC does not emit compact import groups; got {other:?}"
                        ),
                    }
                }
            }
            Payload::FunctionSection(reader) => {
                for func_ty_result in reader {
                    func_space_type_idx.push(func_ty_result.expect("func idx"));
                }
            }
            Payload::ExportSection(reader) => {
                for ex in reader {
                    let ex = ex.expect("well-formed export");
                    if ex.name == "adapter" {
                        assert_eq!(ex.kind, wasmparser::ExternalKind::Func);
                        adapter_func_idx = Some(ex.index);
                    }
                }
            }
            _ => {}
        }
    }

    let func_idx = adapter_func_idx.expect("adapter export present");
    let ty_idx = func_space_type_idx[func_idx as usize];
    recorded_types[ty_idx as usize].clone()
}

#[test]
fn add_u32_u32_generates_validating_adapter() {
    let func_ty = add_u32_u32_functype();

    // Pick indices that exercise the "target lives at func 0" happy
    // path — no post-return, no memory / realloc references (unused
    // in the scalar POC anyway).
    let bytes = generate_lift_adapter(
        &func_ty,
        /* memory_idx     */ 0,
        /* realloc_idx    */ 0,
        /* post_return    */ None,
        /* core_target    */ 0,
        StringEncoding::Utf8,
    )
    .expect("adapter generation succeeds");

    // 1. Validation with wasmparser — this is the load-bearing
    //    correctness assertion: it proves the bytes decode as a
    //    well-formed core module *and* that every instruction in the
    //    adapter body type-checks against the declared adapter and
    //    target signatures.
    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the generated adapter module");

    // 2. + 3. Exported function's signature must match the input
    //         FuncType's flat form: `(i32, i32) -> i32`.
    let (params, results) = adapter_signature(&bytes);
    assert_eq!(
        params,
        vec![wasmparser::ValType::I32, wasmparser::ValType::I32],
        "adapter params must match the flat lowering of (u32, u32)"
    );
    assert_eq!(
        results,
        vec![wasmparser::ValType::I32],
        "adapter result must match the flat lowering of u32"
    );
}

#[test]
fn aggregate_param_is_rejected_up_front() {
    // `string` is a POC-scoped aggregate: needs memory + realloc.
    let mut strings = StringTable::new();
    let a = strings.intern("s");
    let func_ty = FuncType {
        params: Box::new([(a, ValType::Prim(PrimValType::String))]),
        result: None,
        is_async: false,
    };
    let err = generate_lift_adapter(&func_ty, 0, 0, None, 0, StringEncoding::Utf8)
        .expect_err("aggregate must be rejected");
    assert_eq!(err, GenError::UnsupportedAggregate);
}

#[test]
fn async_lift_is_rejected_up_front() {
    let func_ty = FuncType {
        params: Box::new([]),
        result: None,
        is_async: true,
    };
    let err = generate_lift_adapter(&func_ty, 0, 0, None, 0, StringEncoding::Utf8)
        .expect_err("async lift must be rejected");
    assert!(matches!(err, GenError::UnsupportedFeature { .. }));
}

#[test]
fn post_return_lift_validates() {
    // Same shape as the happy path but with a post-return declared.
    // The generator lays out imports so target sits at func 0 and
    // post-return sits at func 1; the adapter itself is func 2.
    let func_ty = add_u32_u32_functype();
    let bytes = generate_lift_adapter(
        &func_ty,
        0,
        0,
        Some(1),
        0,
        StringEncoding::Utf8,
    )
    .expect("adapter generation succeeds with post-return");
    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("post-return adapter validates");

    let (params, results) = adapter_signature(&bytes);
    assert_eq!(
        params,
        vec![wasmparser::ValType::I32, wasmparser::ValType::I32]
    );
    assert_eq!(results, vec![wasmparser::ValType::I32]);
}
