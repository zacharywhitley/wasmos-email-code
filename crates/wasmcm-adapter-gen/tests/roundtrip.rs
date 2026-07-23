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
    generate_lift_adapter, generate_lower_adapter, GenError, NoTypeRefs, TypeResolver,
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
                    let ft = func_ty_result.expect("func type only in generator output");
                    recorded_types
                        .push((ft.params().to_vec(), ft.results().to_vec()));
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
                                panic!(
                                    "generator only emits function imports; got {:?}",
                                    imp.ty
                                );
                            }
                        }
                        other => panic!(
                            "generator does not emit compact import groups; got {other:?}"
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
    let bytes = generate_lift_adapter(
        &func_ty,
        &NoTypeRefs,
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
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
    let err = generate_lift_adapter(
        &func_ty,
        &NoTypeRefs,
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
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
    let err = generate_lift_adapter(
        &func_ty,
        &NoTypeRefs,
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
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

    let instance = wasmtime::Instance::new(
        &mut store,
        &module,
        &[swap_target.into()],
    )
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
    let types = vec![DefValType::Option(Box::new(ValType::Prim(PrimValType::U32)))];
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
        wasmtime::Instance::new(&mut store, &module, &[sink.into()])
            .expect("instance wires up");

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
        RecordField { name: field_labels[0], ty: ValType::Prim(PrimValType::U32) },
        RecordField { name: field_labels[1], ty: ValType::Prim(PrimValType::F32) },
        RecordField { name: field_labels[2], ty: ValType::Prim(PrimValType::U64) },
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
    let module = wasmtime::Module::new(&engine, &bytes)
        .expect("wasmtime accepts the record adapter");
    let mut store = wasmtime::Store::new(&engine, ());
    // Mock target: adds the u32 x to the u64 z, ignores y.
    let target = wasmtime::Func::wrap(
        &mut store,
        |x: i32, _y: f32, z: i64| -> i64 { z + i64::from(x.cast_unsigned()) },
    );
    let instance = wasmtime::Instance::new(&mut store, &module, &[target.into()])
        .expect("instance wires up");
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
        VariantCase { name: a, ty: Some(ValType::Prim(PrimValType::F32)), refines: None },
        VariantCase { name: b, ty: Some(ValType::Prim(PrimValType::S64)), refines: None },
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
    let module = wasmtime::Module::new(&engine, &bytes)
        .expect("wasmtime accepts the variant adapter");
    let mut store = wasmtime::Store::new(&engine, ());
    let target = wasmtime::Func::wrap(
        &mut store,
        |disc: i32, payload: i64| -> i64 { if disc == 1 { payload } else { 0 } },
    );
    let instance = wasmtime::Instance::new(&mut store, &module, &[target.into()])
        .expect("instance wires up");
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
    let types = vec![DefValType::Option(Box::new(ValType::Prim(PrimValType::U32)))];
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
    let module =
        wasmtime::Module::new(&engine, &bytes).expect("wasmtime accepts option adapter");
    let mut store = wasmtime::Store::new(&engine, ());
    let target = wasmtime::Func::wrap(
        &mut store,
        |disc: i32, payload: i32| -> i32 { disc.wrapping_mul(1000) + payload },
    );
    let instance = wasmtime::Instance::new(&mut store, &module, &[target.into()])
        .expect("instance wires up");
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
    let module =
        wasmtime::Module::new(&engine, &bytes).expect("wasmtime accepts result adapter");
    let mut store = wasmtime::Store::new(&engine, ());
    let target = wasmtime::Func::wrap(
        &mut store,
        |disc: i32, payload: i32| -> i32 { if disc == 0 { payload } else { -payload } },
    );
    let instance = wasmtime::Instance::new(&mut store, &module, &[target.into()])
        .expect("instance wires up");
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
    let module = wasmtime::Module::new(&engine, &bytes)
        .expect("wasmtime accepts flags-16 adapter");
    let mut store = wasmtime::Store::new(&engine, ());
    // Identity target — the point is to see the exact bit pattern
    // come out on the other side.
    let target = wasmtime::Func::wrap(&mut store, |b: i32| -> i32 { b });
    let instance = wasmtime::Instance::new(&mut store, &module, &[target.into()])
        .expect("instance wires up");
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
    let err = generate_lift_adapter(
        &ft,
        &NoTypeRefs,
        0,
        0,
        Some(7),
        7,
        StringEncoding::Utf8,
    )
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
    assert_eq!(params, vec![wasmparser::ValType::I32, wasmparser::ValType::I32]);
    assert_eq!(results, vec![wasmparser::ValType::I32]);
}

#[test]
fn lower_and_lift_flat_passthrough_bytes_match_scalar() {
    // The R1 flat-passthrough body is symmetric; both entry points
    // must emit bit-identical bytes for the same (func_ty, opts,
    // no-post-return) tuple. This test pins that so a later R2 body
    // divergence has to break the equality intentionally.
    let ft = add_u32_u32_functype();
    let lift = generate_lift_adapter(
        &ft,
        &NoTypeRefs,
        0,
        0,
        None,
        0,
        StringEncoding::Utf8,
    )
    .expect("lift generation succeeds");
    let lower = generate_lower_adapter(
        &ft,
        &NoTypeRefs,
        0,
        0,
        0,
        StringEncoding::Utf8,
    )
    .expect("lower generation succeeds");
    assert_eq!(
        lift, lower,
        "R1 flat-passthrough bodies must be identical between lift and lower for a \
         shape with no post-return opt"
    );
}

#[test]
fn lower_tuple_swap_adapter_executes() {
    // End-to-end proof that the lower adapter runs — instantiate its
    // bytes through wasmtime, wire an imported swap target, and check
    // the flat pair round-trips.
    let (ft, types) = swap_functype();
    let bytes = generate_lower_adapter(
        &ft,
        &SliceResolver(&types),
        0,
        0,
        0,
        StringEncoding::Utf8,
    )
    .expect("lower swap adapter generation succeeds");

    let engine = wasmtime::Engine::default();
    let module = wasmtime::Module::new(&engine, &bytes)
        .expect("wasmtime accepts the lower swap adapter");

    let mut store = wasmtime::Store::new(&engine, ());
    let target = wasmtime::Func::wrap(
        &mut store,
        |a: i32, b: i32| -> (i32, i32) { (b, a) },
    );
    let instance = wasmtime::Instance::new(&mut store, &module, &[target.into()])
        .expect("instance wires up");
    let adapter = instance
        .get_typed_func::<(i32, i32), (i32, i32)>(&mut store, "adapter")
        .expect("adapter has the flat swap signature");
    let (out_a, out_b) = adapter
        .call(&mut store, (11, -7))
        .expect("lower adapter call succeeds");
    assert_eq!((out_a, out_b), (-7, 11));
}
