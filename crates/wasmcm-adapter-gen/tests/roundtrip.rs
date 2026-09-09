//! Round-trip tests for the Milestone 10 R1 adapter generator.
//!
//! Scalars: generate the adapter for `add(u32, u32) -> u32` and its
//! post-return variant, then feed the bytes back through
//! `wasmparser::Validator` and check the exported adapter's signature
//! matches the flat form.
//!
//! Aggregates (R1): generate an adapter for
//! `swap: func(t: tuple<u32, s32>) -> tuple<s32, u32>` and prove it
//! actually runs — instantiate against a mock core target that swaps
//! its 2 i32 params, call the adapter, and assert the output matches
//! the reference swap. Also cover the deferred / memory-mode surface
//! (strings, lists, error-context) to lock in the up-front rejection
//! shape so runtime callers get a clean fallback signal.

use wasmcm_adapter_gen::{
    generate_fused_lift_adapter, generate_fused_lift_adapter_with_ret, generate_lift_adapter,
    generate_lower_adapter, GenError, NoTypeRefs, TypeResolver,
};
use wasmcm_canonical::StringEncoding;
use wasmcm_ir::{
    DefValType, FuncType, PrimValType, RecordField, StringId, StringTable, TypeIdx, ValType,
    VariantCase,
};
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
fn adapter_signature(bytes: &[u8]) -> (Vec<wasmparser::ValType>, Vec<wasmparser::ValType>) {
    // Track: recorded func-type bodies (indexed by type idx), and the
    // func-type index for each function in the module's func space
    // (imports first, then defined funcs in Function-section order).
    let mut recorded_types: Vec<(Vec<wasmparser::ValType>, Vec<wasmparser::ValType>)> = Vec::new();
    let mut func_space_type_idx: Vec<u32> = Vec::new();
    let mut adapter_func_idx: Option<u32> = None;

    for payload_result in Parser::new(0).parse_all(bytes) {
        match payload_result.expect("well-formed module payload") {
            Payload::TypeSection(reader) => {
                for func_ty_result in reader.into_iter_err_on_gc_types() {
                    let ft = func_ty_result.expect("func type only in generator output");
                    recorded_types.push((ft.params().to_vec(), ft.results().to_vec()));
                }
            }
            Payload::ImportSection(reader) => {
                for group in reader {
                    // The generator only emits single (non-compact)
                    // imports; decode each `Imports::Single`
                    // accordingly.
                    match group.expect("well-formed import group") {
                        wasmparser::Imports::Single(_, imp) => {
                            if let TypeRef::Func(ty_idx) = imp.ty {
                                func_space_type_idx.push(ty_idx);
                            } else {
                                panic!("generator only emits function imports; got {:?}", imp.ty);
                            }
                        }
                        other => {
                            panic!("generator does not emit compact import groups; got {other:?}")
                        }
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
    // in the flat-passthrough body anyway).
    let bytes = generate_lift_adapter(
        &func_ty,
        &NoTypeRefs,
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
fn string_param_flat_adapter_validates() {
    // `string` flat form is `[i32, i32]` — the (ptr, tagged code
    // units) header. In canon-lift trampoline mode the header flows
    // straight through to the core target, which reads its own linear
    // memory using the ptr; the adapter itself never touches memory.
    // Fused lift-then-lower (adapter *copies* the payload between two
    // component memories) is deferred to the R2 round.
    let mut strings = StringTable::new();
    let s = strings.intern("s");
    let func_ty = FuncType {
        params: Box::new([(s, ValType::Prim(PrimValType::String))]),
        result: None,
        is_async: false,
    };
    let bytes = generate_lift_adapter(&func_ty, &NoTypeRefs, 0, 0, None, 0, StringEncoding::Utf8)
        .expect("string param adapter generation succeeds (flat passthrough)");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the string-param adapter");
    let (params, results) = adapter_signature(&bytes);
    assert_eq!(
        params,
        vec![wasmparser::ValType::I32, wasmparser::ValType::I32],
        "string flat form: [i32 ptr, i32 tagged-code-units]"
    );
    assert!(results.is_empty());
}

#[test]
fn error_context_is_rejected_as_deferred() {
    // `error-context` in primvaltype position — a whole value family
    // deferred pre-M10; the runtime rejects it downstream too. R1
    // surfaces it as `UnsupportedAggregate` so callers can log the
    // deferral cleanly.
    let mut strings = StringTable::new();
    let e = strings.intern("e");
    let func_ty = FuncType {
        params: Box::new([(e, ValType::Prim(PrimValType::ErrorContext))]),
        result: None,
        is_async: false,
    };
    let err = generate_lift_adapter(&func_ty, &NoTypeRefs, 0, 0, None, 0, StringEncoding::Utf8)
        .expect_err("error-context must be rejected");
    assert!(matches!(err, GenError::UnsupportedAggregate { .. }));
}

#[test]
fn async_lift_is_rejected_up_front() {
    let func_ty = FuncType {
        params: Box::new([]),
        result: None,
        is_async: true,
    };
    let err = generate_lift_adapter(&func_ty, &NoTypeRefs, 0, 0, None, 0, StringEncoding::Utf8)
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
        &NoTypeRefs,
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

// ---------------------------------------------------------------------
// Aggregate coverage.
//
// The R1 generator handles fixed-shape flat aggregates as a
// passthrough: the flat sequence flows through the adapter verbatim
// (records / tuples / variants / options / results / enums / flags /
// own / borrow). Below we cover the signature check with `wasmparser`
// for each covered arm, plus one *executable* test (`swap`) proving
// the emitted bytes actually run against a mock core target.
// ---------------------------------------------------------------------

/// Slice-backed [`TypeResolver`] wrapper — kept locally so tests can
/// hand a `&[DefValType]` slice through the `&dyn TypeResolver` API
/// with a single reference borrow.
struct SliceResolver<'a>(&'a [DefValType]);

impl TypeResolver for SliceResolver<'_> {
    fn resolve(&self, idx: TypeIdx) -> Option<&DefValType> {
        self.0.get(idx.0 as usize)
    }
}

/// Intern a slice of labels into a fresh `StringTable`, returning the
/// interned `StringId`s in the same order as the input slice.
fn intern_labels(strings: &mut StringTable, labels: &[&str]) -> Vec<StringId> {
    labels.iter().map(|l| strings.intern(l)).collect()
}

/// Build `swap: func(t: tuple<u32, s32>) -> tuple<s32, u32>`.
///
/// The two tuples live at TypeIdx(0) and TypeIdx(1) respectively, so
/// the returned `Vec<DefValType>` is the type table the tests hand to
/// the generator.
fn swap_functype() -> (FuncType, Vec<DefValType>) {
    let mut strings = StringTable::new();
    let t = strings.intern("t");
    let type_table = vec![
        DefValType::Tuple(Box::new([
            ValType::Prim(PrimValType::U32),
            ValType::Prim(PrimValType::S32),
        ])),
        DefValType::Tuple(Box::new([
            ValType::Prim(PrimValType::S32),
            ValType::Prim(PrimValType::U32),
        ])),
    ];
    let ft = FuncType {
        params: Box::new([(t, ValType::Ref(TypeIdx(0)))]),
        result: Some(ValType::Ref(TypeIdx(1))),
        is_async: false,
    };
    (ft, type_table)
}

#[test]
fn tuple_swap_adapter_validates() {
    // Signature check — the executable test below proves the bytes
    // also run; this one catches shape regressions cheaply.
    let (ft, types) = swap_functype();
    let bytes = generate_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
    .expect("swap adapter generation succeeds");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the swap adapter");

    let (params, results) = adapter_signature(&bytes);
    assert_eq!(
        params,
        vec![wasmparser::ValType::I32, wasmparser::ValType::I32],
        "tuple<u32, s32> flat form = (i32, i32)"
    );
    assert_eq!(
        results,
        vec![wasmparser::ValType::I32, wasmparser::ValType::I32],
        "tuple<s32, u32> flat form = (i32, i32)"
    );
}

#[test]
fn tuple_swap_adapter_executes() {
    // End-to-end: instantiate the generated module through wasmtime's
    // core surface, wire an imported `swap(i32, i32) -> (i32, i32)`
    // core function, call the adapter, and assert the returned pair
    // matches the reference swap. This is the load-bearing "the
    // generator actually emits correct code" assertion for the R1
    // round.
    let (ft, types) = swap_functype();
    let bytes = generate_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
    .expect("swap adapter generation succeeds");

    let engine = wasmtime::Engine::default();
    let module =
        wasmtime::Module::new(&engine, &bytes).expect("wasmtime accepts the generated bytes");

    let mut store = wasmtime::Store::new(&engine, ());
    // The generator emits every import under module "wasmcm:adapter-poc".
    // For the swap fixture only `f0` (the core target) matters.
    let swap_target = wasmtime::Func::wrap(
        &mut store,
        // wasmtime's Func::wrap uses tuple-return for multi-value.
        |a: i32, b: i32| -> (i32, i32) { (b, a) },
    );

    let instance = wasmtime::Instance::new(&mut store, &module, &[swap_target.into()])
        .expect("instance wires up");

    let adapter = instance
        .get_typed_func::<(i32, i32), (i32, i32)>(&mut store, "adapter")
        .expect("adapter has the flat swap signature");

    let (out_a, out_b) = adapter
        .call(&mut store, (7, -3))
        .expect("adapter call succeeds");
    assert_eq!(
        (out_a, out_b),
        (-3, 7),
        "generated adapter must round-trip the mock swap target"
    );
}

#[test]
fn record_flat_adapter_validates() {
    // `record { x: u32, y: f32, z: u64 }` — flat form: [i32, f32, i64].
    let mut strings = StringTable::new();
    let r = strings.intern("r");
    let field_labels = intern_labels(&mut strings, &["x", "y", "z"]);
    let types = vec![DefValType::Record(Box::new([
        RecordField {
            name: field_labels[0],
            ty: ValType::Prim(PrimValType::U32),
        },
        RecordField {
            name: field_labels[1],
            ty: ValType::Prim(PrimValType::F32),
        },
        RecordField {
            name: field_labels[2],
            ty: ValType::Prim(PrimValType::U64),
        },
    ]))];
    let ft = FuncType {
        params: Box::new([(r, ValType::Ref(TypeIdx(0)))]),
        result: None,
        is_async: false,
    };
    let bytes = generate_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
    .expect("record adapter generation succeeds");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the record adapter");
    let (params, results) = adapter_signature(&bytes);
    assert_eq!(
        params,
        vec![
            wasmparser::ValType::I32,
            wasmparser::ValType::F32,
            wasmparser::ValType::I64,
        ]
    );
    assert!(results.is_empty());
}

#[test]
fn enum_flat_adapter_validates() {
    let mut strings = StringTable::new();
    let e = strings.intern("e");
    let case_labels = intern_labels(&mut strings, &["one", "two", "three"]);
    let types = vec![DefValType::Enum(Box::new([
        case_labels[0],
        case_labels[1],
        case_labels[2],
    ]))];
    let ft = FuncType {
        params: Box::new([(e, ValType::Ref(TypeIdx(0)))]),
        result: Some(ValType::Ref(TypeIdx(0))),
        is_async: false,
    };
    let bytes = generate_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
    .expect("enum adapter generation succeeds");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the enum adapter");
    let (params, results) = adapter_signature(&bytes);
    assert_eq!(params, vec![wasmparser::ValType::I32]);
    assert_eq!(results, vec![wasmparser::ValType::I32]);
}

#[test]
fn flags_flat_adapter_validates() {
    // 33 labels → 2 i32 slots (ceil(33 / 32) = 2).
    let mut strings = StringTable::new();
    let f = strings.intern("f");
    let mut label_ids = Vec::new();
    for i in 0..33u32 {
        let s = format!("flag_{i}");
        label_ids.push(strings.intern(&s));
    }
    let types = vec![DefValType::Flags(label_ids.into_boxed_slice())];
    let ft = FuncType {
        params: Box::new([(f, ValType::Ref(TypeIdx(0)))]),
        result: None,
        is_async: false,
    };
    let bytes = generate_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
    .expect("flags adapter generation succeeds");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the flags adapter");
    let (params, _) = adapter_signature(&bytes);
    assert_eq!(
        params,
        vec![wasmparser::ValType::I32, wasmparser::ValType::I32],
        "flags(33) flat form must be [i32, i32]"
    );
}

#[test]
fn variant_join_flat_adapter_validates() {
    // `variant { a(f32), b(i64) }` — join of f32 & i64 = i64. Flat
    // form: [i32 disc, i64 payload].
    let mut strings = StringTable::new();
    let v = strings.intern("v");
    let a = strings.intern("a");
    let b = strings.intern("b");
    let types = vec![DefValType::Variant(Box::new([
        VariantCase {
            name: a,
            ty: Some(ValType::Prim(PrimValType::F32)),
            refines: None,
        },
        VariantCase {
            name: b,
            ty: Some(ValType::Prim(PrimValType::S64)),
            refines: None,
        },
    ]))];
    let ft = FuncType {
        params: Box::new([(v, ValType::Ref(TypeIdx(0)))]),
        result: None,
        is_async: false,
    };
    let bytes = generate_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
    .expect("variant adapter generation succeeds");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the variant adapter");
    let (params, _) = adapter_signature(&bytes);
    assert_eq!(
        params,
        vec![wasmparser::ValType::I32, wasmparser::ValType::I64],
        "variant flat form: [i32 disc, i64 join(f32, i64)]"
    );
}

#[test]
fn option_flat_adapter_validates() {
    // `option<u32>` — variant { none, some(u32) }; flat = [i32, i32].
    let mut strings = StringTable::new();
    let o = strings.intern("o");
    let types = vec![DefValType::Option(Box::new(ValType::Prim(
        PrimValType::U32,
    )))];
    let ft = FuncType {
        params: Box::new([(o, ValType::Ref(TypeIdx(0)))]),
        result: None,
        is_async: false,
    };
    let bytes = generate_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
    .expect("option adapter generation succeeds");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the option adapter");
    let (params, _) = adapter_signature(&bytes);
    assert_eq!(
        params,
        vec![wasmparser::ValType::I32, wasmparser::ValType::I32],
        "option<u32> flat form: [i32 disc, i32 payload]"
    );
}

#[test]
fn list_u8_flat_adapter_validates() {
    // `list<u8>` — flat is `[i32, i32]` (ptr + count). Canon-lift
    // trampoline mode passes the header straight to the core target,
    // which reads the element buffer from its own linear memory
    // using the ptr. Fused lift-then-lower (adapter *copies* the
    // element buffer between two component memories) is deferred.
    let mut strings = StringTable::new();
    let l = strings.intern("l");
    let types = vec![DefValType::List(Box::new(ValType::Prim(PrimValType::U8)))];
    let ft = FuncType {
        params: Box::new([(l, ValType::Ref(TypeIdx(0)))]),
        result: None,
        is_async: false,
    };
    let bytes = generate_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
    .expect("list<u8> adapter generation succeeds (flat passthrough)");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the list<u8> adapter");
    let (params, results) = adapter_signature(&bytes);
    assert_eq!(
        params,
        vec![wasmparser::ValType::I32, wasmparser::ValType::I32],
        "list<u8> flat form: [i32 ptr, i32 count]"
    );
    assert!(results.is_empty());
}

#[test]
fn list_u8_flat_adapter_executes() {
    // End-to-end: wire an imported `sink(ptr: i32, count: i32) -> ()`
    // as the core target, then call the adapter with a fabricated
    // (ptr, count) pair and assert the target received it verbatim.
    // The adapter body doesn't touch memory in canon-lift trampoline
    // mode — this test proves the (ptr, count) header flows through
    // unmodified.
    use std::sync::{Arc, Mutex};

    let mut strings = StringTable::new();
    let l = strings.intern("l");
    let types = vec![DefValType::List(Box::new(ValType::Prim(PrimValType::U8)))];
    let ft = FuncType {
        params: Box::new([(l, ValType::Ref(TypeIdx(0)))]),
        result: None,
        is_async: false,
    };
    let bytes = generate_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
    .expect("list<u8> adapter generation succeeds");

    let engine = wasmtime::Engine::default();
    let module =
        wasmtime::Module::new(&engine, &bytes).expect("wasmtime accepts the list<u8> adapter");

    // Track what the mock core target saw so the assertion can pin
    // both the ptr and the count from *inside* the sink. Wasmtime
    // `Func::wrap` requires the closure be Send+Sync, so use
    // Arc<Mutex<_>> rather than Rc<RefCell<_>>.
    let seen: Arc<Mutex<Option<(i32, i32)>>> = Arc::new(Mutex::new(None));
    let seen_clone = Arc::clone(&seen);

    let mut store = wasmtime::Store::new(&engine, ());
    let sink = wasmtime::Func::wrap(&mut store, move |ptr: i32, count: i32| {
        *seen_clone.lock().unwrap() = Some((ptr, count));
    });

    let instance =
        wasmtime::Instance::new(&mut store, &module, &[sink.into()]).expect("instance wires up");

    let adapter = instance
        .get_typed_func::<(i32, i32), ()>(&mut store, "adapter")
        .expect("adapter has (i32, i32) -> () signature");
    adapter
        .call(&mut store, (0x1234, 42))
        .expect("adapter call succeeds");
    assert_eq!(*seen.lock().unwrap(), Some((0x1234, 42)));
}

// ---------------------------------------------------------------------
// Executable aggregate roundtrips.
//
// The per-arm `_validates` tests above prove the emitted bytes decode
// and type-check. These tests additionally prove the emitted body
// *runs* — instantiate the adapter against a mock core target whose
// signature matches the flat form, call it, and pin the result.
// Coverage: one aggregate per M10 kind (record, variant-with-payload,
// option, result, flags-16-labels, list<u8>). `tuple` already has an
// executable roundtrip in `tuple_swap_adapter_executes`; enum's
// executable coverage is identical to a plain `i32 -> i32` scalar and
// is already covered by `add_u32_u32_generates_validating_adapter` on
// the shape side plus `enum_flat_adapter_validates` on the flat form.
// ---------------------------------------------------------------------

#[test]
fn record_flat_adapter_executes() {
    // record { x: u32, y: f32, z: u64 } -> u64 total (mock target
    // returns z + x). Flat form: (i32, f32, i64) -> i64.
    let mut strings = StringTable::new();
    let r = strings.intern("r");
    let field_labels = intern_labels(&mut strings, &["x", "y", "z"]);
    let types = vec![DefValType::Record(Box::new([
        RecordField {
            name: field_labels[0],
            ty: ValType::Prim(PrimValType::U32),
        },
        RecordField {
            name: field_labels[1],
            ty: ValType::Prim(PrimValType::F32),
        },
        RecordField {
            name: field_labels[2],
            ty: ValType::Prim(PrimValType::U64),
        },
    ]))];
    let ft = FuncType {
        params: Box::new([(r, ValType::Ref(TypeIdx(0)))]),
        result: Some(ValType::Prim(PrimValType::U64)),
        is_async: false,
    };
    let bytes = generate_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
    .expect("record adapter generation succeeds");

    let engine = wasmtime::Engine::default();
    let module =
        wasmtime::Module::new(&engine, &bytes).expect("wasmtime accepts the record adapter");
    let mut store = wasmtime::Store::new(&engine, ());
    // Mock target: adds the u32 x to the u64 z, ignores y.
    let target = wasmtime::Func::wrap(&mut store, |x: i32, _y: f32, z: i64| -> i64 {
        z + i64::from(x.cast_unsigned())
    });
    let instance =
        wasmtime::Instance::new(&mut store, &module, &[target.into()]).expect("instance wires up");
    let adapter = instance
        .get_typed_func::<(i32, f32, i64), i64>(&mut store, "adapter")
        .expect("adapter has the flat record signature");
    let out = adapter
        .call(&mut store, (7, 3.5, 1_000_000_000_000))
        .expect("adapter call succeeds");
    assert_eq!(out, 1_000_000_000_007);
}

#[test]
fn variant_with_payload_adapter_executes() {
    // variant { a(f32), b(s64) } -> s64. Flat form: (i32 disc, i64
    // join). Mock target: returns the payload interpreted as s64 when
    // disc==1, else zero. This proves the disc + joined payload pass
    // through unmodified.
    let mut strings = StringTable::new();
    let v = strings.intern("v");
    let a = strings.intern("a");
    let b = strings.intern("b");
    let types = vec![DefValType::Variant(Box::new([
        VariantCase {
            name: a,
            ty: Some(ValType::Prim(PrimValType::F32)),
            refines: None,
        },
        VariantCase {
            name: b,
            ty: Some(ValType::Prim(PrimValType::S64)),
            refines: None,
        },
    ]))];
    let ft = FuncType {
        params: Box::new([(v, ValType::Ref(TypeIdx(0)))]),
        result: Some(ValType::Prim(PrimValType::S64)),
        is_async: false,
    };
    let bytes = generate_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
    .expect("variant adapter generation succeeds");

    let engine = wasmtime::Engine::default();
    let module =
        wasmtime::Module::new(&engine, &bytes).expect("wasmtime accepts the variant adapter");
    let mut store = wasmtime::Store::new(&engine, ());
    let target = wasmtime::Func::wrap(&mut store, |disc: i32, payload: i64| -> i64 {
        if disc == 1 {
            payload
        } else {
            0
        }
    });
    let instance =
        wasmtime::Instance::new(&mut store, &module, &[target.into()]).expect("instance wires up");
    let adapter = instance
        .get_typed_func::<(i32, i64), i64>(&mut store, "adapter")
        .expect("adapter has (i32, i64) -> i64");
    // Case `b(s64)`: disc = 1, payload = -12345.
    let out = adapter.call(&mut store, (1, -12345)).expect("call ok");
    assert_eq!(out, -12345);
    // Case `a(f32)`: disc = 0. Payload bits are ignored by mock.
    let out2 = adapter
        .call(&mut store, (0, i64::from(f32::to_bits(1.5))))
        .expect("call ok");
    assert_eq!(out2, 0);
}

#[test]
fn option_u32_adapter_executes() {
    // option<u32> — variant { none, some(u32) }; flat = (i32, i32).
    // Mock target sums disc + payload so we can pin the flat form.
    let mut strings = StringTable::new();
    let o = strings.intern("o");
    let types = vec![DefValType::Option(Box::new(ValType::Prim(
        PrimValType::U32,
    )))];
    let ft = FuncType {
        params: Box::new([(o, ValType::Ref(TypeIdx(0)))]),
        result: Some(ValType::Prim(PrimValType::U32)),
        is_async: false,
    };
    let bytes = generate_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
    .expect("option adapter generation succeeds");

    let engine = wasmtime::Engine::default();
    let module = wasmtime::Module::new(&engine, &bytes).expect("wasmtime accepts option adapter");
    let mut store = wasmtime::Store::new(&engine, ());
    let target = wasmtime::Func::wrap(&mut store, |disc: i32, payload: i32| -> i32 {
        disc.wrapping_mul(1000) + payload
    });
    let instance =
        wasmtime::Instance::new(&mut store, &module, &[target.into()]).expect("instance wires up");
    let adapter = instance
        .get_typed_func::<(i32, i32), i32>(&mut store, "adapter")
        .expect("adapter has (i32, i32) -> i32");
    // some(42): disc = 1, payload = 42 -> 1042
    assert_eq!(adapter.call(&mut store, (1, 42)).unwrap(), 1042);
    // none: disc = 0, payload = don't-care -> 0
    assert_eq!(adapter.call(&mut store, (0, 999)).unwrap(), 999);
}

#[test]
fn result_u32_s32_adapter_executes() {
    // result<u32, s32> — variant { ok(u32), err(s32) }; flat = (i32, i32).
    // Mock target returns the payload negated if the disc says err.
    let mut strings = StringTable::new();
    let r = strings.intern("r");
    let types = vec![DefValType::Result {
        ok: Some(Box::new(ValType::Prim(PrimValType::U32))),
        err: Some(Box::new(ValType::Prim(PrimValType::S32))),
    }];
    let ft = FuncType {
        params: Box::new([(r, ValType::Ref(TypeIdx(0)))]),
        result: Some(ValType::Prim(PrimValType::S32)),
        is_async: false,
    };
    let bytes = generate_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
    .expect("result adapter generation succeeds");

    let engine = wasmtime::Engine::default();
    let module = wasmtime::Module::new(&engine, &bytes).expect("wasmtime accepts result adapter");
    let mut store = wasmtime::Store::new(&engine, ());
    let target = wasmtime::Func::wrap(&mut store, |disc: i32, payload: i32| -> i32 {
        if disc == 0 {
            payload
        } else {
            -payload
        }
    });
    let instance =
        wasmtime::Instance::new(&mut store, &module, &[target.into()]).expect("instance wires up");
    let adapter = instance
        .get_typed_func::<(i32, i32), i32>(&mut store, "adapter")
        .expect("adapter has (i32, i32) -> i32");
    // ok(7)  -> 7 ; err(9) -> -9
    assert_eq!(adapter.call(&mut store, (0, 7)).unwrap(), 7);
    assert_eq!(adapter.call(&mut store, (1, 9)).unwrap(), -9);
}

#[test]
fn flags_16_adapter_executes() {
    // flags<16 labels> — ceil(16 / 32) = 1 i32 slot. Mock target
    // returns the bitfield straight back; the executable roundtrip
    // proves the single i32 flows through unmodified.
    let mut strings = StringTable::new();
    let f = strings.intern("f");
    let mut label_ids = Vec::new();
    for i in 0..16u32 {
        let s = format!("bit_{i}");
        label_ids.push(strings.intern(&s));
    }
    let types = vec![DefValType::Flags(label_ids.into_boxed_slice())];
    let ft = FuncType {
        params: Box::new([(f, ValType::Ref(TypeIdx(0)))]),
        result: Some(ValType::Ref(TypeIdx(0))),
        is_async: false,
    };
    let bytes = generate_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
    .expect("flags-16 adapter generation succeeds");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates flags-16 adapter");
    let (params, results) = adapter_signature(&bytes);
    assert_eq!(
        params,
        vec![wasmparser::ValType::I32],
        "flags(16) flat form must be [i32]"
    );
    assert_eq!(results, vec![wasmparser::ValType::I32]);

    let engine = wasmtime::Engine::default();
    let module = wasmtime::Module::new(&engine, &bytes).expect("wasmtime accepts flags-16 adapter");
    let mut store = wasmtime::Store::new(&engine, ());
    // Identity target — the point is to see the exact bit pattern
    // come out on the other side.
    let target = wasmtime::Func::wrap(&mut store, |b: i32| -> i32 { b });
    let instance =
        wasmtime::Instance::new(&mut store, &module, &[target.into()]).expect("instance wires up");
    let adapter = instance
        .get_typed_func::<i32, i32>(&mut store, "adapter")
        .expect("adapter has i32 -> i32");
    // Set every 2nd bit within the low 16 = 0b0101_0101_0101_0101 = 0x5555.
    assert_eq!(adapter.call(&mut store, 0x5555).unwrap(), 0x5555);
    // Also exercise all-set within the 16-bit window.
    assert_eq!(adapter.call(&mut store, 0xFFFF).unwrap(), 0xFFFF);
}

#[test]
fn target_and_post_return_collision_is_rejected() {
    // Regression: the two import slots have incompatible signatures
    // (target: params → results; post-return: results → ()). Sharing
    // an index would silently bind one signature to the shared slot
    // and leave the other unapplied. The generator must reject the
    // collision up front rather than emit a mis-typed module.
    let ft = add_u32_u32_functype();
    let err = generate_lift_adapter(&ft, &NoTypeRefs, 0, 0, Some(7), 7, StringEncoding::Utf8)
        .expect_err("collision must be rejected");
    match err {
        GenError::TargetAndPostReturnCollide { idx } => assert_eq!(idx, 7),
        other => panic!("expected TargetAndPostReturnCollide, got {other:?}"),
    }
}

#[test]
fn multi_slot_post_return_lift_validates() {
    // The `swap` shape has 2 flat return slots. Adding a post-return
    // exercises the multi-value save/restore path in the code emitter:
    // we must stash the two i32 returns into scratch locals, call
    // post-return with them, then re-push for the adapter's own
    // return.
    let (ft, types) = swap_functype();
    let bytes = generate_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        0,
        Some(1),
        0,
        StringEncoding::Utf8,
    )
    .expect("multi-slot post-return adapter generation succeeds");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the multi-slot post-return adapter");

    let (params, results) = adapter_signature(&bytes);
    assert_eq!(
        params,
        vec![wasmparser::ValType::I32, wasmparser::ValType::I32]
    );
    assert_eq!(
        results,
        vec![wasmparser::ValType::I32, wasmparser::ValType::I32]
    );
}

// ---------------------------------------------------------------------
// canon-lower coverage.
//
// The R1 flat-passthrough body is bit-identical between lift and
// lower — only the semantic role of the target changes (guest core
// func vs host callback trampoline). Confirm the entry point emits
// validating bytes, exposes the same flat signature as its lift
// counterpart, and produces bit-identical output for a shape neither
// path applies special post-return handling to.
// ---------------------------------------------------------------------

#[test]
fn lower_scalar_add_generates_validating_adapter() {
    let ft = add_u32_u32_functype();
    let bytes = generate_lower_adapter(
        &ft,
        &NoTypeRefs,
        0,
        0,
        /* core_target */ 0,
        StringEncoding::Utf8,
    )
    .expect("lower adapter generation succeeds");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the generated lower adapter");

    let (params, results) = adapter_signature(&bytes);
    assert_eq!(
        params,
        vec![wasmparser::ValType::I32, wasmparser::ValType::I32]
    );
    assert_eq!(results, vec![wasmparser::ValType::I32]);
}

#[test]
fn lower_and_lift_flat_passthrough_bytes_match_scalar() {
    // The R1 flat-passthrough body is symmetric; both entry points
    // must emit bit-identical bytes for the same (func_ty, opts,
    // no-post-return) tuple. This test pins that so a later R2 body
    // divergence has to break the equality intentionally.
    let ft = add_u32_u32_functype();
    let lift = generate_lift_adapter(&ft, &NoTypeRefs, 0, 0, None, 0, StringEncoding::Utf8)
        .expect("lift generation succeeds");
    let lower = generate_lower_adapter(&ft, &NoTypeRefs, 0, 0, 0, StringEncoding::Utf8)
        .expect("lower generation succeeds");
    assert_eq!(
        lift, lower,
        "R1 flat-passthrough bodies must be identical between lift and lower for a \
         shape with no post-return opt"
    );
}

// ---------------------------------------------------------------------
// R4.1 fused-mode emission — `list<u8>` and utf-8 `string`.
//
// The R1 flat-passthrough body forwards (ptr, len) verbatim; R4.1
// emits a real memory.copy from a source memory into a target
// memory via a realloc call. These tests validate the emitted bytes
// (wasmparser) and execute the adapter end-to-end (wasmtime) to
// prove the copy actually moves bytes.
// ---------------------------------------------------------------------

#[test]
fn fused_list_u8_adapter_validates_and_executes() {
    use std::sync::{Arc, Mutex};

    let mut strings = StringTable::new();
    let l = strings.intern("l");
    let types = vec![DefValType::List(Box::new(ValType::Prim(PrimValType::U8)))];
    let ft = FuncType {
        params: Box::new([(l, ValType::Ref(TypeIdx(0)))]),
        result: None,
        is_async: false,
    };
    let bytes = generate_fused_lift_adapter(
        &ft,
        &SliceResolver(&types),
        /* src_memory_idx */ 0,
        /* tgt_memory_idx */ 1,
        /* realloc_idx    */ 0,
        /* post_return    */ None,
        /* core_target    */ 1,
        StringEncoding::Utf8,
    )
    .expect("fused list<u8> adapter generation succeeds");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the fused list<u8> adapter");

    // End-to-end: wire two memories and a realloc that bump-allocates
    // in tgt_mem, then a sink target that reads (tgt_ptr, len) bytes
    // from tgt_mem and hands them back for pinning. The load-bearing
    // assertion is that the target sees the source bytes verbatim at
    // a *target-side* address the realloc handed out.
    let engine = wasmtime::Engine::default();
    let module = wasmtime::Module::new(&engine, &bytes)
        .expect("wasmtime accepts the fused list<u8> adapter");

    let mut store = wasmtime::Store::new(&engine, ());
    let src_mem =
        wasmtime::Memory::new(&mut store, wasmtime::MemoryType::new(1, None)).expect("src mem");
    let tgt_mem =
        wasmtime::Memory::new(&mut store, wasmtime::MemoryType::new(1, None)).expect("tgt mem");
    // Seed source bytes.
    let src_ptr: u32 = 128;
    let payload = b"hello, world!";
    src_mem
        .write(&mut store, src_ptr as usize, payload)
        .expect("seed src");

    // Bump allocator for realloc — starts allocations at 4096 in tgt_mem.
    let bump: Arc<Mutex<u32>> = Arc::new(Mutex::new(4096));
    let bump_clone = Arc::clone(&bump);
    let realloc = wasmtime::Func::wrap(
        &mut store,
        move |_orig_ptr: i32, _orig_size: i32, _align: i32, size: i32| -> i32 {
            #[allow(clippy::cast_sign_loss)]
            let s = size as u32;
            let mut guard = bump_clone.lock().unwrap();
            let out = *guard;
            *guard = guard.saturating_add(s);
            #[allow(clippy::cast_possible_wrap)]
            {
                out as i32
            }
        },
    );

    // Sink target: reads (ptr, len) bytes out of tgt_mem so the test
    // can assert on the copied content.
    let seen: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen);
    let tgt_mem_clone = tgt_mem;
    let sink = wasmtime::Func::wrap(
        &mut store,
        move |mut caller: wasmtime::Caller<'_, ()>, ptr: i32, len: i32| {
            #[allow(clippy::cast_sign_loss)]
            let ptr_u = ptr as u32;
            #[allow(clippy::cast_sign_loss)]
            let len_u = len as u32;
            let mut buf = alloc::vec![0u8; len_u as usize];
            tgt_mem_clone
                .read(&mut caller, ptr_u as usize, &mut buf)
                .expect("read tgt");
            *seen_clone.lock().unwrap() = buf;
        },
    );

    // Import order matches build_import_section_fused:
    //   src_mem, tgt_mem, f0 (realloc), f1 (sink target).
    let instance = wasmtime::Instance::new(
        &mut store,
        &module,
        &[src_mem.into(), tgt_mem.into(), realloc.into(), sink.into()],
    )
    .expect("instance wires up");
    let adapter = instance
        .get_typed_func::<(i32, i32), ()>(&mut store, "adapter")
        .expect("adapter has (i32, i32) -> ()");
    #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
    let byte_len_i32 = payload.len() as i32;
    #[allow(clippy::cast_possible_wrap)]
    adapter
        .call(&mut store, (src_ptr as i32, byte_len_i32))
        .expect("adapter call succeeds");
    let seen_bytes = seen.lock().unwrap().clone();
    assert_eq!(
        seen_bytes, payload,
        "fused adapter must copy source bytes into target memory verbatim"
    );
    // Cursor advanced by exactly payload.len() — one realloc call.
    #[allow(clippy::cast_possible_truncation)]
    let bumped = payload.len() as u32;
    assert_eq!(*bump.lock().unwrap(), 4096 + bumped);
}

#[test]
fn fused_utf8_string_adapter_validates() {
    // utf-8 string uses the same (ptr, byte-len) shape as list<u8>;
    // byte-len IS the tagged code-units value under Utf8. Validate
    // that the emitted module is well-formed; the executable test
    // above already pins the memory.copy dispatch for the shared
    // shape.
    let mut strings = StringTable::new();
    let s = strings.intern("s");
    let ft = FuncType {
        params: Box::new([(s, ValType::Prim(PrimValType::String))]),
        result: None,
        is_async: false,
    };
    let bytes =
        generate_fused_lift_adapter(&ft, &NoTypeRefs, 0, 1, 0, None, 1, StringEncoding::Utf8)
            .expect("fused utf-8 string adapter generation succeeds");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the fused utf-8 string adapter");
}

// ---------------------------------------------------------------------
// R4.2 fused-mode emission — utf-16 / latin1+utf16 strings and
// list<T> for trivially-copyable scalar `T`.
//
// Same `realloc + memory.copy` skeleton as the R4.1 shapes, with a
// per-plan derivation of byte_len and (for latin1+utf16) align. The
// executable tests below wire two memories, seed source bytes, and
// pin that the sink target sees the payload at a target-side address
// the realloc handed out. The `list<record>` case still defers — a
// list of aggregates carrying out-of-line data (or a record leaf
// that isn't a scalar prim) needs a per-element marshal loop the
// classifier explicitly excludes.
// ---------------------------------------------------------------------

/// Shared execution harness for the R4.2 executable tests. Wires
/// src_mem, tgt_mem, a bump-alloc realloc, and a sink that copies
/// (ptr, count) bytes out of tgt_mem into `seen`.
///
/// Returns `seen` alongside the count of bytes the realloc actually
/// bump-consumed so the caller can pin both the payload and the
/// alignment / size derivation.
#[allow(clippy::type_complexity)]
fn run_fused_copy_case(
    bytes: &[u8],
    src_ptr: u32,
    payload_bytes: &[u8],
    adapter_second_slot: i32,
) -> (Vec<u8>, u32) {
    use std::sync::{Arc, Mutex};

    let engine = wasmtime::Engine::default();
    let module =
        wasmtime::Module::new(&engine, bytes).expect("wasmtime accepts the R4.2 fused adapter");

    let mut store = wasmtime::Store::new(&engine, ());
    let src_mem =
        wasmtime::Memory::new(&mut store, wasmtime::MemoryType::new(1, None)).expect("src mem");
    let tgt_mem =
        wasmtime::Memory::new(&mut store, wasmtime::MemoryType::new(1, None)).expect("tgt mem");
    src_mem
        .write(&mut store, src_ptr as usize, payload_bytes)
        .expect("seed src");

    // Bump-allocator realloc — starts at 4096 in tgt_mem. Records
    // the cumulative bumped byte count so tests can pin exactly
    // what the plan-derived byte_len was.
    let bump: Arc<Mutex<u32>> = Arc::new(Mutex::new(4096));
    let bump_clone = Arc::clone(&bump);
    let realloc = wasmtime::Func::wrap(
        &mut store,
        move |_orig_ptr: i32, _orig_size: i32, _align: i32, size: i32| -> i32 {
            #[allow(clippy::cast_sign_loss)]
            let s = size as u32;
            let mut guard = bump_clone.lock().unwrap();
            let out = *guard;
            *guard = guard.saturating_add(s);
            #[allow(clippy::cast_possible_wrap)]
            {
                out as i32
            }
        },
    );

    // Sink reads (ptr, second_slot) — but the second slot's
    // semantic depends on the plan (byte length for `list<u8>`,
    // code-unit count for utf-16, etc.). We always read
    // `payload_bytes.len()` bytes out of tgt_mem starting at ptr —
    // the caller supplies the payload the seed wrote, and we want
    // to prove the copy round-tripped it byte-identical.
    let seen: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen);
    let tgt_mem_clone = tgt_mem;
    let payload_len: u32 = u32::try_from(payload_bytes.len()).expect("payload fits u32");
    let sink = wasmtime::Func::wrap(
        &mut store,
        move |mut caller: wasmtime::Caller<'_, ()>, ptr: i32, _second_slot: i32| {
            #[allow(clippy::cast_sign_loss)]
            let ptr_u = ptr as u32;
            let mut buf = alloc::vec![0u8; payload_len as usize];
            tgt_mem_clone
                .read(&mut caller, ptr_u as usize, &mut buf)
                .expect("read tgt");
            *seen_clone.lock().unwrap() = buf;
        },
    );

    let instance = wasmtime::Instance::new(
        &mut store,
        &module,
        &[src_mem.into(), tgt_mem.into(), realloc.into(), sink.into()],
    )
    .expect("instance wires up");
    let adapter = instance
        .get_typed_func::<(i32, i32), ()>(&mut store, "adapter")
        .expect("adapter has (i32, i32) -> ()");
    #[allow(clippy::cast_possible_wrap)]
    adapter
        .call(&mut store, (src_ptr as i32, adapter_second_slot))
        .expect("adapter call succeeds");
    let seen_bytes = seen.lock().unwrap().clone();
    let bumped = *bump.lock().unwrap() - 4096;
    (seen_bytes, bumped)
}

#[test]
fn fused_utf16_string_adapter_validates_and_executes() {
    // utf-16 string — second slot is a code-unit count; the plan
    // must derive `byte_len = code_units << 1` for realloc /
    // memory.copy, and pass the count verbatim to the target.
    let mut strings = StringTable::new();
    let s = strings.intern("s");
    let ft = FuncType {
        params: Box::new([(s, ValType::Prim(PrimValType::String))]),
        result: None,
        is_async: false,
    };
    let bytes = generate_fused_lift_adapter(
        &ft,
        &NoTypeRefs,
        /* src_memory */ 0,
        /* tgt_memory */ 1,
        /* realloc     */ 0,
        None,
        /* target      */ 1,
        StringEncoding::Utf16,
    )
    .expect("utf-16 fused adapter generation succeeds");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the utf-16 fused adapter");

    // "hi" = 2 utf-16 code units, 4 bytes.
    let payload: &[u8] = &[0x68, 0x00, 0x69, 0x00];
    let (seen, bumped) = run_fused_copy_case(&bytes, 256, payload, 2);
    assert_eq!(
        seen, payload,
        "utf-16 payload must round-trip byte-identical"
    );
    assert_eq!(bumped, 4, "byte_len must be code_units << 1 = 4");
}

#[test]
fn fused_latin1_utf16_string_latin1_branch_executes() {
    // latin1+utf16 with tag bit CLEAR — plan-derived
    // `align = 1 << 0 = 1`, `byte_len = tagged << 0 = tagged`.
    // Second slot passes through unchanged so the target sees the
    // same tag-bit-clear length it received.
    let mut strings = StringTable::new();
    let s = strings.intern("s");
    let ft = FuncType {
        params: Box::new([(s, ValType::Prim(PrimValType::String))]),
        result: None,
        is_async: false,
    };
    let bytes = generate_fused_lift_adapter(
        &ft,
        &NoTypeRefs,
        0,
        1,
        0,
        None,
        1,
        StringEncoding::Latin1Utf16,
    )
    .expect("latin1+utf16 fused adapter generation succeeds");
    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the latin1+utf16 fused adapter");

    let payload: &[u8] = b"caf\xE9"; // 4 latin-1 bytes, "café"
    let tagged: i32 = 4; // tag bit clear -> latin-1 branch
    let (seen, bumped) = run_fused_copy_case(&bytes, 256, payload, tagged);
    assert_eq!(
        seen, payload,
        "latin-1 payload must round-trip byte-identical"
    );
    assert_eq!(bumped, 4, "latin-1 branch: byte_len == tagged == 4");
}

#[test]
fn fused_latin1_utf16_string_utf16_branch_executes() {
    // latin1+utf16 with tag bit SET — plan-derived
    // `align = 1 << 1 = 2`, `code_units = tagged ^ UTF16_TAG`,
    // `byte_len = code_units << 1`. Reuse the same emitted adapter
    // (the branch-free arithmetic covers both branches without a
    // re-generate).
    let mut strings = StringTable::new();
    let s = strings.intern("s");
    let ft = FuncType {
        params: Box::new([(s, ValType::Prim(PrimValType::String))]),
        result: None,
        is_async: false,
    };
    let bytes = generate_fused_lift_adapter(
        &ft,
        &NoTypeRefs,
        0,
        1,
        0,
        None,
        1,
        StringEncoding::Latin1Utf16,
    )
    .expect("latin1+utf16 fused adapter generation succeeds");

    // "hi" as utf-16 LE = [0x68, 0x00, 0x69, 0x00], 2 code units.
    let payload: &[u8] = &[0x68, 0x00, 0x69, 0x00];
    // tagged = code_units | UTF16_TAG = 2 | 0x8000_0000 = 0x8000_0002.
    // As i32 that's -2_147_483_646.
    #[allow(clippy::cast_possible_wrap)]
    let tagged: i32 = (2u32 | wasmcm_canonical::UTF16_TAG) as i32;
    let (seen, bumped) = run_fused_copy_case(&bytes, 512, payload, tagged);
    assert_eq!(seen, payload, "utf-16 branch payload must round-trip");
    assert_eq!(bumped, 4, "utf-16 branch: byte_len == code_units << 1 == 4");
}

#[test]
fn fused_list_u32_adapter_validates_and_executes() {
    // list<u32> — element size 4, align 4. `byte_len = count * 4`.
    let mut strings = StringTable::new();
    let l = strings.intern("l");
    let types = vec![DefValType::List(Box::new(ValType::Prim(PrimValType::U32)))];
    let ft = FuncType {
        params: Box::new([(l, ValType::Ref(TypeIdx(0)))]),
        result: None,
        is_async: false,
    };
    let bytes = generate_fused_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        1,
        0,
        None,
        1,
        StringEncoding::Utf8,
    )
    .expect("list<u32> fused adapter generation succeeds");
    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the list<u32> fused adapter");

    // Three u32s little-endian: [0x0000_0001, 0x0000_0002, 0xDEAD_BEEF].
    let payload: &[u8] = &[
        0x01, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0xEF, 0xBE, 0xAD, 0xDE,
    ];
    let (seen, bumped) = run_fused_copy_case(&bytes, 256, payload, 3);
    assert_eq!(seen, payload, "list<u32> element buffer must round-trip");
    assert_eq!(bumped, 12, "byte_len = count * elem_size = 3 * 4 = 12");
}

#[test]
fn fused_list_u16_adapter_validates_and_executes() {
    // list<u16> — element size 2, align 2. Covers the non-4-aligned
    // trivially-copyable path so the `emit_derived_byte_len::List`
    // arm isn't just a stand-in for `list<u32>`.
    let mut strings = StringTable::new();
    let l = strings.intern("l");
    let types = vec![DefValType::List(Box::new(ValType::Prim(PrimValType::U16)))];
    let ft = FuncType {
        params: Box::new([(l, ValType::Ref(TypeIdx(0)))]),
        result: None,
        is_async: false,
    };
    let bytes = generate_fused_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        1,
        0,
        None,
        1,
        StringEncoding::Utf8,
    )
    .expect("list<u16> fused adapter generation succeeds");
    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the list<u16> fused adapter");

    // Five u16s little-endian.
    let payload: &[u8] = &[0x01, 0x00, 0x02, 0x00, 0xFF, 0xFF, 0x00, 0x80, 0xEF, 0xBE];
    let (seen, bumped) = run_fused_copy_case(&bytes, 258, payload, 5);
    assert_eq!(seen, payload, "list<u16> element buffer must round-trip");
    assert_eq!(bumped, 10, "byte_len = count * elem_size = 5 * 2 = 10");
}

#[test]
fn fused_list_of_records_is_deferred_with_todo_marker() {
    // Records nest structure the classifier does not treat as
    // trivially-copyable (records aren't scalar prims, even when
    // every field is one). Emission still refuses with an R4.N
    // marker naming the missing per-element loop.
    let mut strings = StringTable::new();
    let l = strings.intern("l");
    let field_labels = intern_labels(&mut strings, &["a"]);
    let types = vec![
        DefValType::Record(Box::new([RecordField {
            name: field_labels[0],
            ty: ValType::Prim(PrimValType::U32),
        }])),
        DefValType::List(Box::new(ValType::Ref(TypeIdx(0)))),
    ];
    let ft = FuncType {
        params: Box::new([(l, ValType::Ref(TypeIdx(1)))]),
        result: None,
        is_async: false,
    };
    let err = generate_fused_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        1,
        0,
        None,
        1,
        StringEncoding::Utf8,
    )
    .expect_err("list<record> fused emission must defer");
    match err {
        GenError::MemoryModeNotYetImplemented { reason } => {
            assert!(
                reason.contains("R4.N"),
                "reason must carry R4.N marker: {reason}"
            );
            assert!(reason.contains("list"));
        }
        other => panic!("expected MemoryModeNotYetImplemented, got {other:?}"),
    }
}

#[test]
fn fused_string_result_still_deferred() {
    // R4.2 lands more param shapes but leaves the return-side
    // wiring on R4.N — a function whose result is a string / list
    // needs a source-side realloc + mirror memory.copy that today's
    // entry point does not carry. Pin the marker so a future R4.N
    // that lands the return wiring has to explicitly close this
    // test.
    // No params; the return string carries the deferred shape.
    let ft = FuncType {
        params: Box::new([]),
        result: Some(ValType::Prim(PrimValType::String)),
        is_async: false,
    };
    let err = generate_fused_lift_adapter(&ft, &NoTypeRefs, 0, 1, 0, None, 1, StringEncoding::Utf8)
        .expect_err("fused-mode return of string must defer");
    match err {
        GenError::MemoryModeNotYetImplemented { reason } => {
            assert!(
                reason.contains("R4.N"),
                "reason must carry R4.N marker: {reason}"
            );
            assert!(
                reason.contains("return"),
                "reason must name return: {reason}"
            );
        }
        other => panic!("expected MemoryModeNotYetImplemented, got {other:?}"),
    }
}

#[test]
fn fused_same_memory_import_rejected() {
    let mut strings = StringTable::new();
    let l = strings.intern("l");
    let types = vec![DefValType::List(Box::new(ValType::Prim(PrimValType::U8)))];
    let ft = FuncType {
        params: Box::new([(l, ValType::Ref(TypeIdx(0)))]),
        result: None,
        is_async: false,
    };
    let err = generate_fused_lift_adapter(
        &ft,
        &SliceResolver(&types),
        /* src == tgt */ 0,
        0,
        0,
        None,
        1,
        StringEncoding::Utf8,
    )
    .expect_err("same-memory fused mode must be rejected");
    assert!(matches!(err, GenError::UnsupportedFeature { .. }));
}

// alloc used by fused test helper.
extern crate alloc;

// ---------------------------------------------------------------------
// R4.N landing — fused-mode return of a payload-bearing type
// (`generate_fused_lift_adapter_with_ret`) and per-element `list<string>`
// param loop.
//
// The `_with_ret` entry point carries both `tgt_realloc_idx` and
// `src_realloc_idx` so the return path can mirror-copy the target's
// (tgt_ptr, second_slot) payload back into `src_mem`. The
// per-element `list<string>` loop reads header rows out of
// `src_mem`, per-row calls `tgt_realloc` for the sub-payload,
// `memory.copy`s the sub-payload bytes, and writes the target-side
// row back into `tgt_mem`.
//
// Sub-heldouts (list<string> for utf-16 / latin1+utf16 encodings,
// list<list<_>>, list<own<_>>) are pinned by their marker tests.
// ---------------------------------------------------------------------

/// Shared execution harness for the R4.N `_with_ret` executable
/// tests. Wires `src_mem`, `tgt_mem`, a bump-alloc realloc for each
/// direction (indices 0 and 1 by convention), and a target func
/// that seeds a fixed payload into `tgt_mem` and returns
/// `(tgt_ptr, second_slot)`. Returns the bytes the sink read out of
/// `src_mem` (via the returned adapter's src-side ptr).
fn run_fused_return_case(
    bytes: &[u8],
    payload_bytes: &[u8],
    second_slot: i32,
    tgt_seed_addr: u32,
) -> Vec<u8> {
    use std::sync::{Arc, Mutex};

    let engine = wasmtime::Engine::default();
    let module =
        wasmtime::Module::new(&engine, bytes).expect("wasmtime accepts the R4.N _with_ret adapter");

    let mut store = wasmtime::Store::new(&engine, ());
    let src_mem =
        wasmtime::Memory::new(&mut store, wasmtime::MemoryType::new(1, None)).expect("src mem");
    let tgt_mem =
        wasmtime::Memory::new(&mut store, wasmtime::MemoryType::new(1, None)).expect("tgt mem");

    // Seed the payload into tgt_mem at a fixed address the target
    // will return.
    tgt_mem
        .write(&mut store, tgt_seed_addr as usize, payload_bytes)
        .expect("seed tgt");

    // tgt_realloc — starts at 4096; only used if the func also
    // takes payload-bearing params (this harness's target has none).
    let tgt_bump: Arc<Mutex<u32>> = Arc::new(Mutex::new(4096));
    let tgt_bump_clone = Arc::clone(&tgt_bump);
    let tgt_realloc = wasmtime::Func::wrap(
        &mut store,
        move |_orig_ptr: i32, _orig_size: i32, _align: i32, size: i32| -> i32 {
            #[allow(clippy::cast_sign_loss)]
            let s = size as u32;
            let mut g = tgt_bump_clone.lock().unwrap();
            let out = *g;
            *g = g.saturating_add(s);
            #[allow(clippy::cast_possible_wrap)]
            {
                out as i32
            }
        },
    );

    // src_realloc — starts at 8192 so a caller can visually
    // distinguish src-side allocations from tgt-side ones.
    let src_bump: Arc<Mutex<u32>> = Arc::new(Mutex::new(8192));
    let src_bump_clone = Arc::clone(&src_bump);
    let src_realloc = wasmtime::Func::wrap(
        &mut store,
        move |_orig_ptr: i32, _orig_size: i32, _align: i32, size: i32| -> i32 {
            #[allow(clippy::cast_sign_loss)]
            let s = size as u32;
            let mut g = src_bump_clone.lock().unwrap();
            let out = *g;
            *g = g.saturating_add(s);
            #[allow(clippy::cast_possible_wrap)]
            {
                out as i32
            }
        },
    );

    // Core target: returns the seeded (ptr, second_slot).
    #[allow(clippy::cast_possible_wrap)]
    let tgt_seed_i32 = tgt_seed_addr as i32;
    let target = wasmtime::Func::wrap(&mut store, move || -> (i32, i32) {
        (tgt_seed_i32, second_slot)
    });

    // Import order matches build_import_section_fused:
    //   src_mem, tgt_mem, f0 (tgt_realloc), f1 (src_realloc), f2 (target).
    let instance = wasmtime::Instance::new(
        &mut store,
        &module,
        &[
            src_mem.into(),
            tgt_mem.into(),
            tgt_realloc.into(),
            src_realloc.into(),
            target.into(),
        ],
    )
    .expect("instance wires up");
    let adapter = instance
        .get_typed_func::<(), (i32, i32)>(&mut store, "adapter")
        .expect("adapter has () -> (i32, i32)");
    let (src_ptr, out_second) = adapter.call(&mut store, ()).expect("adapter call succeeds");
    assert_eq!(
        out_second, second_slot,
        "adapter must pass second_slot through verbatim"
    );

    // Read the payload back out of src_mem at the adapter's returned
    // src_ptr, so tests can pin the mirror copy round-tripped bytes.
    let mut seen = alloc::vec![0u8; payload_bytes.len()];
    #[allow(clippy::cast_sign_loss)]
    let src_ptr_u = src_ptr as u32;
    src_mem
        .read(&mut store, src_ptr_u as usize, &mut seen)
        .expect("read src");
    seen
}

#[test]
fn fused_return_string_utf8_mirror_copy_executes() {
    // func() -> string   (utf-8) — the target hands back a
    // (tgt_ptr, byte_len) pair pointing into tgt_mem; the adapter
    // must src_realloc a matching buffer in src_mem, memory.copy
    // the bytes across, and return (src_ptr, byte_len).
    let ft = FuncType {
        params: Box::new([]),
        result: Some(ValType::Prim(PrimValType::String)),
        is_async: false,
    };
    let bytes = generate_fused_lift_adapter_with_ret(
        &ft,
        &NoTypeRefs,
        /* src_mem     */ 0,
        /* tgt_mem     */ 1,
        /* tgt_realloc */ 0,
        /* src_realloc */ 1,
        /* post_return */ None,
        /* target      */ 2,
        StringEncoding::Utf8,
    )
    .expect("fused-with-ret utf-8 string return generation succeeds");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the utf-8 string-return fused adapter");

    let payload = b"hello, world!";
    #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
    let byte_len = payload.len() as i32;
    let seen = run_fused_return_case(&bytes, payload, byte_len, 256);
    assert_eq!(
        seen, payload,
        "return-side mirror copy must round-trip utf-8 bytes"
    );
}

#[test]
fn fused_return_list_u32_mirror_copy_executes() {
    // func() -> list<u32> — return-side mirror copy for the R4.2
    // `List { elem_size: 4, elem_align: 4 }` shape.
    let mut strings = StringTable::new();
    let _ = strings.intern("_");
    let types = vec![DefValType::List(Box::new(ValType::Prim(PrimValType::U32)))];
    let ft = FuncType {
        params: Box::new([]),
        result: Some(ValType::Ref(TypeIdx(0))),
        is_async: false,
    };
    let bytes = generate_fused_lift_adapter_with_ret(
        &ft,
        &SliceResolver(&types),
        0,
        1,
        0,
        1,
        None,
        2,
        StringEncoding::Utf8,
    )
    .expect("fused-with-ret list<u32> return generation succeeds");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the list<u32>-return fused adapter");

    // Three u32s: [0xAABB_CCDD, 0x1234_5678, 0xDEAD_BEEF] little-endian.
    let payload: &[u8] = &[
        0xDD, 0xCC, 0xBB, 0xAA, 0x78, 0x56, 0x34, 0x12, 0xEF, 0xBE, 0xAD, 0xDE,
    ];
    // second_slot for list<u32> is the element count.
    let seen = run_fused_return_case(&bytes, payload, 3, 512);
    assert_eq!(
        seen, payload,
        "return-side mirror copy must round-trip list<u32>"
    );
}

#[test]
fn fused_return_utf16_string_mirror_copy_executes() {
    // func() -> string   under Utf16 — byte_len = code_units << 1,
    // align = 2. Proves the mirror-copy return covers the derived-
    // arith Copy plans, not just the constant-align `Bytes` arm.
    let ft = FuncType {
        params: Box::new([]),
        result: Some(ValType::Prim(PrimValType::String)),
        is_async: false,
    };
    let bytes = generate_fused_lift_adapter_with_ret(
        &ft,
        &NoTypeRefs,
        0,
        1,
        0,
        1,
        None,
        2,
        StringEncoding::Utf16,
    )
    .expect("fused-with-ret utf-16 string return generation succeeds");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the utf-16 string-return fused adapter");

    // "hi" utf-16 LE = 2 code units, 4 bytes.
    let payload: &[u8] = &[0x68, 0x00, 0x69, 0x00];
    let seen = run_fused_return_case(&bytes, payload, 2, 384);
    assert_eq!(
        seen, payload,
        "utf-16 return payload must round-trip byte-identical"
    );
}

#[test]
fn fused_with_ret_same_realloc_rejected() {
    // Both directions need their own realloc import so a caller
    // cannot accidentally free / overwrite via the wrong side. The
    // entry point rejects tgt == src at the top so the misuse
    // cannot silently sneak through.
    let ft = FuncType {
        params: Box::new([]),
        result: Some(ValType::Prim(PrimValType::String)),
        is_async: false,
    };
    let err = generate_fused_lift_adapter_with_ret(
        &ft,
        &NoTypeRefs,
        0,
        1,
        /* tgt_realloc */ 0,
        /* src_realloc */ 0,
        None,
        1,
        StringEncoding::Utf8,
    )
    .expect_err("same-realloc must be rejected");
    assert!(matches!(err, GenError::UnsupportedFeature { .. }));
}

/// Shared execution harness for the `list<string>` per-element
/// loop test: seeds a header buffer and per-row utf-8 payloads
/// into `src_mem`, wires a target that reads (hdr_ptr, count)
/// from `tgt_mem` and copies each row's payload back out for
/// pinning. Returns the recovered strings in order.
#[allow(clippy::type_complexity)]
fn run_fused_list_string_case(bytes: &[u8], src_hdr_ptr: u32, rows: &[&[u8]]) -> Vec<Vec<u8>> {
    use std::sync::{Arc, Mutex};

    let engine = wasmtime::Engine::default();
    let module = wasmtime::Module::new(&engine, bytes)
        .expect("wasmtime accepts the R4.N list<string> fused adapter");

    let mut store = wasmtime::Store::new(&engine, ());
    let src_mem =
        wasmtime::Memory::new(&mut store, wasmtime::MemoryType::new(1, None)).expect("src mem");
    let tgt_mem =
        wasmtime::Memory::new(&mut store, wasmtime::MemoryType::new(1, None)).expect("tgt mem");

    // Seed the source-side header + payloads. Pack sub-payloads
    // immediately after the header buffer for compactness.
    #[allow(clippy::cast_possible_truncation)]
    let hdr_size = (rows.len() as u32).saturating_mul(8);
    let mut sub_cursor = src_hdr_ptr.saturating_add(hdr_size).saturating_add(64);
    let mut header_buf = alloc::vec![0u8; hdr_size as usize];
    for (i, row) in rows.iter().enumerate() {
        let off = i * 8;
        let sub_len = u32::try_from(row.len()).expect("row fits u32");
        header_buf[off..off + 4].copy_from_slice(&sub_cursor.to_le_bytes());
        header_buf[off + 4..off + 8].copy_from_slice(&sub_len.to_le_bytes());
        src_mem
            .write(&mut store, sub_cursor as usize, row)
            .expect("seed src payload");
        sub_cursor = sub_cursor.saturating_add(sub_len);
    }
    src_mem
        .write(&mut store, src_hdr_ptr as usize, &header_buf)
        .expect("seed src header");

    // tgt_realloc — bump alloc starting at 4096.
    let bump: Arc<Mutex<u32>> = Arc::new(Mutex::new(4096));
    let bump_clone = Arc::clone(&bump);
    let tgt_realloc = wasmtime::Func::wrap(
        &mut store,
        move |_orig_ptr: i32, _orig_size: i32, _align: i32, size: i32| -> i32 {
            #[allow(clippy::cast_sign_loss)]
            let s = size as u32;
            let mut g = bump_clone.lock().unwrap();
            let out = *g;
            // Round up to align — bump-alloc keeps things simple by
            // 8-byte-aligning every allocation, which covers both the
            // 4-aligned header buffer and the 1-aligned payloads.
            let out_aligned = out.next_multiple_of(8);
            *g = out_aligned.saturating_add(s);
            #[allow(clippy::cast_possible_wrap)]
            {
                out_aligned as i32
            }
        },
    );

    // Sink target: reads (tgt_hdr_ptr, count) from the flat wire,
    // walks the tgt-mem header rows, and copies each row's sub-
    // payload out of tgt_mem into `seen` for pinning.
    let seen: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen);
    let tgt_mem_clone = tgt_mem;
    let sink = wasmtime::Func::wrap(
        &mut store,
        move |mut caller: wasmtime::Caller<'_, ()>, hdr_ptr: i32, count: i32| {
            #[allow(clippy::cast_sign_loss)]
            let hdr_ptr_u = hdr_ptr as u32;
            #[allow(clippy::cast_sign_loss)]
            let count_u = count as u32;
            let mut hdr_buf = alloc::vec![0u8; (count_u as usize) * 8];
            tgt_mem_clone
                .read(&mut caller, hdr_ptr_u as usize, &mut hdr_buf)
                .expect("read tgt hdr");
            let mut out = Vec::with_capacity(count_u as usize);
            for i in 0..count_u {
                let off = (i as usize) * 8;
                let sub_ptr = u32::from_le_bytes(hdr_buf[off..off + 4].try_into().unwrap());
                let sub_len = u32::from_le_bytes(hdr_buf[off + 4..off + 8].try_into().unwrap());
                let mut sub = alloc::vec![0u8; sub_len as usize];
                tgt_mem_clone
                    .read(&mut caller, sub_ptr as usize, &mut sub)
                    .expect("read tgt sub");
                out.push(sub);
            }
            *seen_clone.lock().unwrap() = out;
        },
    );

    // Import order: src_mem, tgt_mem, f0 (tgt_realloc), f1 (sink).
    let instance = wasmtime::Instance::new(
        &mut store,
        &module,
        &[
            src_mem.into(),
            tgt_mem.into(),
            tgt_realloc.into(),
            sink.into(),
        ],
    )
    .expect("instance wires up");
    let adapter = instance
        .get_typed_func::<(i32, i32), ()>(&mut store, "adapter")
        .expect("adapter has (i32, i32) -> ()");
    #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
    let count_i32 = rows.len() as i32;
    #[allow(clippy::cast_possible_wrap)]
    adapter
        .call(&mut store, (src_hdr_ptr as i32, count_i32))
        .expect("adapter call succeeds");
    let out = seen.lock().unwrap().clone();
    out
}

#[test]
fn fused_list_string_utf8_adapter_validates_and_executes() {
    // `list<string>` — R4.N holdout 2 landing shape. Emits a per-
    // element loop that reads each header row out of src_mem, mints
    // a target-side sub-payload allocation, memory.copies the sub-
    // payload bytes, and writes back the tgt-side header row.
    let mut strings = StringTable::new();
    let l = strings.intern("l");
    let types = vec![DefValType::List(Box::new(ValType::Prim(
        PrimValType::String,
    )))];
    let ft = FuncType {
        params: Box::new([(l, ValType::Ref(TypeIdx(0)))]),
        result: None,
        is_async: false,
    };
    let bytes = generate_fused_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        1,
        0,
        None,
        1,
        StringEncoding::Utf8,
    )
    .expect("fused list<string> adapter generation succeeds");

    let mut validator = Validator::new();
    validator
        .validate_all(&bytes)
        .expect("wasmparser validates the list<string> fused adapter");

    // Three utf-8 payloads of varying length.
    let rows: &[&[u8]] = &[b"alpha", b"", b"beta-gamma"];
    let seen = run_fused_list_string_case(&bytes, 128, rows);
    assert_eq!(seen.len(), 3, "adapter must produce three rows");
    assert_eq!(seen[0], b"alpha");
    assert_eq!(seen[1], b"");
    assert_eq!(seen[2], b"beta-gamma");
}

#[test]
fn fused_list_string_utf16_is_sub_heldout() {
    // R4.N per-element loop lands utf-8 only; the utf-16 arithmetic
    // would need a per-row shift + tag preservation the current
    // classifier does not emit.
    let mut strings = StringTable::new();
    let l = strings.intern("l");
    let types = vec![DefValType::List(Box::new(ValType::Prim(
        PrimValType::String,
    )))];
    let ft = FuncType {
        params: Box::new([(l, ValType::Ref(TypeIdx(0)))]),
        result: None,
        is_async: false,
    };
    let err = generate_fused_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        1,
        0,
        None,
        1,
        StringEncoding::Utf16,
    )
    .expect_err("utf-16 list<string> must sub-hold-out");
    match err {
        GenError::MemoryModeNotYetImplemented { reason } => {
            assert!(
                reason.contains("R4.N-holdout"),
                "reason must mark sub-heldout: {reason}"
            );
            assert!(
                reason.contains("utf-16"),
                "reason must name the encoding: {reason}"
            );
        }
        other => panic!("expected MemoryModeNotYetImplemented, got {other:?}"),
    }
}

#[test]
fn fused_list_list_u32_is_sub_heldout() {
    // list<list<u32>> — R4.N-holdout. Each row is [i32 sub_ptr,
    // i32 sub_count] and the sub-list itself needs its own realloc
    // + memory.copy. Sub-heldout because the R4.N loop does not
    // recurse into a nested inner shape today.
    let mut strings = StringTable::new();
    let l = strings.intern("l");
    let types = vec![
        DefValType::List(Box::new(ValType::Prim(PrimValType::U32))),
        DefValType::List(Box::new(ValType::Ref(TypeIdx(0)))),
    ];
    let ft = FuncType {
        params: Box::new([(l, ValType::Ref(TypeIdx(1)))]),
        result: None,
        is_async: false,
    };
    let err = generate_fused_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        1,
        0,
        None,
        1,
        StringEncoding::Utf8,
    )
    .expect_err("list<list<u32>> must sub-hold-out");
    match err {
        GenError::MemoryModeNotYetImplemented { reason } => {
            assert!(
                reason.contains("R4.N-holdout"),
                "reason must mark sub-heldout: {reason}"
            );
            assert!(
                reason.contains("list<list<T>>"),
                "reason must name shape: {reason}"
            );
        }
        other => panic!("expected MemoryModeNotYetImplemented, got {other:?}"),
    }
}

#[test]
fn fused_list_own_is_sub_heldout() {
    // list<own<T>> — R4.N-holdout. Each row is a single i32 handle
    // in the *source* instance's resource table; minting a new
    // handle in the *target* instance's table requires a runtime-
    // side primitive the adapter cannot express in core wasm.
    let mut strings = StringTable::new();
    let l = strings.intern("l");
    // Resource type at TypeIdx(0), Own(TypeIdx(0)) at TypeIdx(1),
    // then List<Own<...>> at TypeIdx(2). The Resource itself is
    // named via an outer type-index the resolver treats as opaque
    // — we don't need a real Resource definition here since
    // `is_handle_element` only walks the Own/Borrow wrapper.
    let types = vec![
        DefValType::Prim(PrimValType::U32), // stand-in resource rep
        DefValType::Own(TypeIdx(0)),
        DefValType::List(Box::new(ValType::Ref(TypeIdx(1)))),
    ];
    let ft = FuncType {
        params: Box::new([(l, ValType::Ref(TypeIdx(2)))]),
        result: None,
        is_async: false,
    };
    let err = generate_fused_lift_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        1,
        0,
        None,
        1,
        StringEncoding::Utf8,
    )
    .expect_err("list<own<T>> must sub-hold-out");
    match err {
        GenError::MemoryModeNotYetImplemented { reason } => {
            assert!(
                reason.contains("R4.N-holdout"),
                "reason must mark sub-heldout: {reason}"
            );
            assert!(
                reason.contains("handle_remap"),
                "reason must name missing primitive: {reason}"
            );
        }
        other => panic!("expected MemoryModeNotYetImplemented, got {other:?}"),
    }
}

#[test]
fn fused_return_list_string_still_deferred() {
    // A `list<string>` *return* stays sub-heldout — the mirror-copy
    // loop for a per-element shape needs its own emission. Pin the
    // marker so a future R4.N landing that closes it must explicitly
    // update this test.
    let mut strings = StringTable::new();
    let _ = strings.intern("_");
    let types = vec![DefValType::List(Box::new(ValType::Prim(
        PrimValType::String,
    )))];
    let ft = FuncType {
        params: Box::new([]),
        result: Some(ValType::Ref(TypeIdx(0))),
        is_async: false,
    };
    let err = generate_fused_lift_adapter_with_ret(
        &ft,
        &SliceResolver(&types),
        0,
        1,
        0,
        1,
        None,
        2,
        StringEncoding::Utf8,
    )
    .expect_err("list<string> return must sub-hold-out");
    match err {
        GenError::MemoryModeNotYetImplemented { reason } => {
            assert!(
                reason.contains("R4.N-holdout"),
                "reason must mark sub-heldout: {reason}"
            );
            assert!(
                reason.contains("list<string>"),
                "reason must name shape: {reason}"
            );
        }
        other => panic!("expected MemoryModeNotYetImplemented, got {other:?}"),
    }
}

#[test]
fn lower_tuple_swap_adapter_executes() {
    // End-to-end proof that the lower adapter runs — instantiate its
    // bytes through wasmtime, wire an imported swap target, and check
    // the flat pair round-trips.
    let (ft, types) = swap_functype();
    let bytes = generate_lower_adapter(&ft, &SliceResolver(&types), 0, 0, 0, StringEncoding::Utf8)
        .expect("lower swap adapter generation succeeds");

    let engine = wasmtime::Engine::default();
    let module =
        wasmtime::Module::new(&engine, &bytes).expect("wasmtime accepts the lower swap adapter");

    let mut store = wasmtime::Store::new(&engine, ());
    let target = wasmtime::Func::wrap(&mut store, |a: i32, b: i32| -> (i32, i32) { (b, a) });
    let instance =
        wasmtime::Instance::new(&mut store, &module, &[target.into()]).expect("instance wires up");
    let adapter = instance
        .get_typed_func::<(i32, i32), (i32, i32)>(&mut store, "adapter")
        .expect("adapter has the flat swap signature");
    let (out_a, out_b) = adapter
        .call(&mut store, (11, -7))
        .expect("lower adapter call succeeds");
    assert_eq!((out_a, out_b), (-7, 11));
}
