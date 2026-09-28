//! Round-trip tests for the R3 / R3-Lower plan helpers.
//!
//! Each test builds a synthetic [`FuncType`], compiles the plan,
//! constructs an owned [`InstanceResources`] with an empty registry
//! (no `own` / `borrow` arms are exercised here — that surface
//! needs the runtime's resource-table machinery), then walks a
//! value through both directions:
//!
//! - `lower_via_plan` (host → guest params) → `lift_params_via_plan`
//!   MUST reproduce the input `Vec<ComponentValue>` bit-identically.
//! - `lower_result_via_plan` (host → guest result) →
//!   `lift_via_plan` MUST reproduce the input `ComponentValue`
//!   bit-identically.
//!
//! These prove the two direction-pairs are exact inverses on the
//! plan-covered surface — the invariant that lets the trampoline
//! mint sites swap `marshal::lift_flat_component_value_memfree` for
//! `lift_params_via_plan` without changing observable semantics.
#![allow(clippy::too_many_lines)]

use super::*;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::ToString;
use alloc::sync::Arc;
use alloc::vec;
use wasmcm_canonical::{CanonError, ComponentValue};
use wasmcm_host_api::Value;
use wasmcm_ir::{Component, DefValType, FuncType, PrimValType, TypeDef, TypeIdx, ValType};

use crate::marshal::ResourceCtx;

fn empty_resources() -> crate::InstanceResources {
    let registry: crate::SharedResourceRegistry =
        Arc::new(crate::nospin::Mutex::new(crate::CanonResourceRegistry {
            tables: BTreeMap::new(),
            owner: wasmcm_resources::InstanceOwner::new(0),
            error_contexts: crate::ErrorContextTable::new(),
            futures: crate::FutureTable::default(),
            waitable_sets: crate::WaitableSetTable::default(),
            streams: crate::StreamTable::default(),
        }));
    crate::InstanceResources {
        registry,
        owner: wasmcm_resources::InstanceOwner::new(0),
        type_idx_to_id: Arc::new(BTreeMap::new()),
        types_with_rep_import: Arc::new(BTreeSet::new()),
        // nm3 imported-resource-drop observer (main @b633bc5).
        // Test-only synthesizer path — empty map is sufficient
        // (no imported-drop observers to fire in the plan-emit
        // tests here).
        imported_drop_observers: Arc::new(crate::nospin::Mutex::new(BTreeMap::new())),
    }
}

/// Build a `FuncType` from raw `(label, ValType)` params + optional
/// result, using `comp.strings` for label interning so the plan
/// builder can resolve them at build time.
fn func_ty(comp: &mut Component, params: &[(&str, ValType)], result: Option<ValType>) -> FuncType {
    let params_boxed: alloc::boxed::Box<[_]> = params
        .iter()
        .map(|(name, vt)| (comp.strings.intern(name), vt.clone()))
        .collect::<Vec<_>>()
        .into_boxed_slice();
    FuncType {
        params: params_boxed,
        result,
        is_async: false,
    }
}

/// Sanity check the invariant every subsequent test relies on:
/// [`lower_via_plan`] and [`lift_params_via_plan`] agree on the
/// flat wire for the scalar arm — the smallest possible plan.
#[test]
fn scalar_params_round_trip() {
    let mut comp = Component::empty(0);
    let ft = func_ty(
        &mut comp,
        &[
            ("a", ValType::Prim(PrimValType::U32)),
            ("b", ValType::Prim(PrimValType::S64)),
            ("c", ValType::Prim(PrimValType::F32)),
            ("d", ValType::Prim(PrimValType::Bool)),
        ],
        None,
    );
    let plan = MarshalPlan::try_build(&comp, &ft)
        .expect("scalar plan builds")
        .expect("scalar plan is covered");
    let resources = empty_resources();
    let mut ctx = ResourceCtx {
        resources: &resources,
        local_to_outer_res: None,
    };

    let inputs = vec![
        ComponentValue::U32(0xDEAD_BEEF),
        ComponentValue::S64(-42),
        ComponentValue::F32(3.5),
        ComponentValue::Bool(true),
    ];
    let lowered = lower_via_plan(&plan, &inputs, &mut ctx).expect("lower_via_plan on scalars");
    assert_eq!(lowered.len(), plan.params_flat_width());
    let recovered = lift_params_via_plan(&plan, &lowered, &mut ctx).expect("lift_params_via_plan");
    assert_eq!(inputs, recovered, "scalar params round-trip must be exact");
}

/// Record + tuple + flags + enum round-trip through both
/// directions — the R3 aggregate surface that R3-Lower must
/// bit-preserve on the trampoline path.
#[test]
fn aggregate_params_round_trip() {
    let mut comp = Component::empty(0);
    // record { x: u32, y: s32 }
    let name_x = comp.strings.intern("x");
    let name_y = comp.strings.intern("y");
    let rec_ty = TypeDef::Defined(DefValType::Record(
        vec![
            wasmcm_ir::RecordField {
                name: name_x,
                ty: ValType::Prim(PrimValType::U32),
            },
            wasmcm_ir::RecordField {
                name: name_y,
                ty: ValType::Prim(PrimValType::S32),
            },
        ]
        .into_boxed_slice(),
    ));
    comp.types.push(rec_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            0,
        )));
    let rec_idx = TypeIdx(0);
    // tuple<f64, u8>
    let tup_ty = TypeDef::Defined(DefValType::Tuple(
        vec![
            ValType::Prim(PrimValType::F64),
            ValType::Prim(PrimValType::U8),
        ]
        .into_boxed_slice(),
    ));
    comp.types.push(tup_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            1,
        )));
    let tup_idx = TypeIdx(1);
    // flags { r, w, x }
    let flag_r = comp.strings.intern("r");
    let flag_w = comp.strings.intern("w");
    let flag_x = comp.strings.intern("x");
    let flags_ty = TypeDef::Defined(DefValType::Flags(
        vec![flag_r, flag_w, flag_x].into_boxed_slice(),
    ));
    comp.types.push(flags_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            2,
        )));
    let flags_idx = TypeIdx(2);
    // enum { red, green, blue }
    let en_red = comp.strings.intern("red");
    let en_green = comp.strings.intern("green");
    let en_blue = comp.strings.intern("blue");
    let enum_ty = TypeDef::Defined(DefValType::Enum(
        vec![en_red, en_green, en_blue].into_boxed_slice(),
    ));
    comp.types.push(enum_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            3,
        )));
    let enum_idx = TypeIdx(3);

    let ft = func_ty(
        &mut comp,
        &[
            ("r", ValType::Ref(rec_idx)),
            ("t", ValType::Ref(tup_idx)),
            ("f", ValType::Ref(flags_idx)),
            ("e", ValType::Ref(enum_idx)),
        ],
        None,
    );
    let plan = MarshalPlan::try_build(&comp, &ft)
        .expect("aggregate plan builds")
        .expect("aggregate plan covered");
    let resources = empty_resources();
    let mut ctx = ResourceCtx {
        resources: &resources,
        local_to_outer_res: None,
    };

    let inputs = vec![
        ComponentValue::Record(vec![
            ("x".to_string(), ComponentValue::U32(0x1234_5678)),
            ("y".to_string(), ComponentValue::S32(-99)),
        ]),
        ComponentValue::Tuple(vec![
            ComponentValue::F64(2.718281828),
            ComponentValue::U8(255),
        ]),
        ComponentValue::Flags(vec!["r".to_string(), "x".to_string()]),
        ComponentValue::Enum {
            case: "green".to_string(),
            case_index: 1,
        },
    ];

    let lowered = lower_via_plan(&plan, &inputs, &mut ctx).expect("lower_via_plan aggregates");
    assert_eq!(lowered.len(), plan.params_flat_width());
    let recovered = lift_params_via_plan(&plan, &lowered, &mut ctx).expect("lift_params_via_plan");
    assert_eq!(inputs, recovered, "aggregate round-trip must be exact");
}

/// `option<u32>` params + result — both `some` and `none` arms —
/// through the R3.1 variant-frame path in both directions.
#[test]
fn option_result_round_trips() {
    let mut comp = Component::empty(0);
    let opt_ty = TypeDef::Defined(DefValType::Option(alloc::boxed::Box::new(ValType::Prim(
        PrimValType::U32,
    ))));
    comp.types.push(opt_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            0,
        )));
    let opt_idx = TypeIdx(0);
    let ft = func_ty(
        &mut comp,
        &[("in", ValType::Ref(opt_idx))],
        Some(ValType::Ref(opt_idx)),
    );
    let plan = MarshalPlan::try_build(&comp, &ft)
        .expect("option plan builds")
        .expect("option plan covered");
    let resources = empty_resources();
    let mut ctx = ResourceCtx {
        resources: &resources,
        local_to_outer_res: None,
    };

    // arm — some(x)
    {
        let arg = ComponentValue::Option(Some(alloc::boxed::Box::new(ComponentValue::U32(7))));
        let lowered = lower_via_plan(&plan, &[arg.clone()], &mut ctx).expect("lower option-some");
        let recovered =
            lift_params_via_plan(&plan, &lowered, &mut ctx).expect("lift option-some param");
        assert_eq!(recovered, vec![arg.clone()], "option-some param round-trip");
        // Also exercise the result direction.
        let lowered_r =
            lower_result_via_plan(&plan, &arg, &mut ctx).expect("lower option-some result");
        let recovered_r = lift_via_plan(&plan, &lowered_r, &mut ctx)
            .expect("lift option-some result")
            .expect("plan result present");
        assert_eq!(recovered_r, arg, "option-some result round-trip");
    }

    // arm — none
    {
        let arg = ComponentValue::Option(None);
        let lowered = lower_via_plan(&plan, &[arg.clone()], &mut ctx).expect("lower option-none");
        let recovered =
            lift_params_via_plan(&plan, &lowered, &mut ctx).expect("lift option-none param");
        assert_eq!(recovered, vec![arg.clone()]);
        let lowered_r =
            lower_result_via_plan(&plan, &arg, &mut ctx).expect("lower option-none result");
        let recovered_r = lift_via_plan(&plan, &lowered_r, &mut ctx)
            .expect("lift option-none result")
            .expect("plan result present");
        assert_eq!(recovered_r, arg);
    }
}

/// `result<u32, s32>` — both `ok` and `err` arms — through the
/// R3.1 variant-frame path in both directions.
#[test]
fn result_shape_round_trip() {
    let mut comp = Component::empty(0);
    let res_ty = TypeDef::Defined(DefValType::Result {
        ok: Some(alloc::boxed::Box::new(ValType::Prim(PrimValType::U32))),
        err: Some(alloc::boxed::Box::new(ValType::Prim(PrimValType::S32))),
    });
    comp.types.push(res_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            0,
        )));
    let res_idx = TypeIdx(0);
    let ft = func_ty(
        &mut comp,
        &[("in", ValType::Ref(res_idx))],
        Some(ValType::Ref(res_idx)),
    );
    let plan = MarshalPlan::try_build(&comp, &ft)
        .expect("result plan builds")
        .expect("result plan covered");
    let resources = empty_resources();
    let mut ctx = ResourceCtx {
        resources: &resources,
        local_to_outer_res: None,
    };

    for arg in [
        ComponentValue::Result(Ok(Some(alloc::boxed::Box::new(ComponentValue::U32(11))))),
        ComponentValue::Result(Err(Some(alloc::boxed::Box::new(ComponentValue::S32(-7))))),
    ] {
        let lowered = lower_via_plan(&plan, &[arg.clone()], &mut ctx).expect("lower result param");
        let recovered_p =
            lift_params_via_plan(&plan, &lowered, &mut ctx).expect("lift result param");
        assert_eq!(recovered_p, vec![arg.clone()], "result param round-trip");
        let lowered_r = lower_result_via_plan(&plan, &arg, &mut ctx).expect("lower result result");
        let recovered_r = lift_via_plan(&plan, &lowered_r, &mut ctx)
            .expect("lift result result")
            .expect("plan result present");
        assert_eq!(recovered_r, arg, "result result round-trip");
    }
}

/// A no-result func with only params. [`lower_result_via_plan`]
/// must NOT be called for it — the helper explicitly guards.
#[test]
fn lower_result_via_plan_rejects_no_result_plan() {
    let mut comp = Component::empty(0);
    let ft = func_ty(&mut comp, &[("a", ValType::Prim(PrimValType::U32))], None);
    let plan = MarshalPlan::try_build(&comp, &ft)
        .expect("plan builds")
        .expect("plan covered");
    let resources = empty_resources();
    let mut ctx = ResourceCtx {
        resources: &resources,
        local_to_outer_res: None,
    };
    let err = lower_result_via_plan(&plan, &ComponentValue::U32(0), &mut ctx)
        .expect_err("no-result plan must reject lower_result_via_plan");
    match err {
        RuntimeError::Canonical(CanonError::TypeMismatch { .. }) => {}
        other => panic!("unexpected error variant: {other:?}"),
    }
}

/// A wire-arity mismatch on the guest → host lift side must
/// surface as [`CanonError::FlatArityMismatch`], not a silent
/// underread that leaves stale values in the flat cursor.
#[test]
fn lift_params_via_plan_rejects_wire_arity_mismatch() {
    let mut comp = Component::empty(0);
    let ft = func_ty(
        &mut comp,
        &[
            ("a", ValType::Prim(PrimValType::U32)),
            ("b", ValType::Prim(PrimValType::U32)),
        ],
        None,
    );
    let plan = MarshalPlan::try_build(&comp, &ft)
        .expect("plan builds")
        .expect("plan covered");
    let resources = empty_resources();
    let mut ctx = ResourceCtx {
        resources: &resources,
        local_to_outer_res: None,
    };
    // Two params of `u32` demand two flat i32 slots. Handing one
    // slot must be rejected up front.
    let too_short = vec![Value::I32(1)];
    let err = lift_params_via_plan(&plan, &too_short, &mut ctx)
        .expect_err("wire-arity mismatch must be rejected");
    match err {
        RuntimeError::Canonical(CanonError::FlatArityMismatch { expected, found }) => {
            assert_eq!(expected, 2);
            assert_eq!(found, 1);
        }
        other => panic!("unexpected error variant: {other:?}"),
    }
}

/// R3-Lower G7 regression (2026-08-13): interface-local `TypeIdx`
/// resolves via `try_build_with_local` but errors via `try_build`.
#[test]
fn try_build_with_local_accepts_interface_scoped_ref() {
    let mut comp = Component::empty(0);
    let name_x = comp.strings.intern("x");
    let name_y = comp.strings.intern("y");

    let iface_local_record = TypeDef::Defined(DefValType::Record(
        vec![
            wasmcm_ir::RecordField {
                name: name_x,
                ty: ValType::Prim(PrimValType::U32),
            },
            wasmcm_ir::RecordField {
                name: name_y,
                ty: ValType::Prim(PrimValType::S32),
            },
        ]
        .into_boxed_slice(),
    ));

    let mut local_types: Vec<Option<TypeDef>> = vec![None; 43];
    local_types[42] = Some(iface_local_record);

    let ft = func_ty(&mut comp, &[("desc", ValType::Ref(TypeIdx(42)))], None);

    let outer_only_err = MarshalPlan::try_build(&comp, &ft)
        .expect_err("outer-only build must error on interface-local Ref");
    match outer_only_err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("42"),
                "diagnostic must name the missing TypeIdx: {msg:?}"
            );
        }
        other => panic!("unexpected error variant: {other:?}"),
    }

    let plan = MarshalPlan::try_build_with_local(&comp, &ft, Some(&local_types), None, None)
        .expect("local-aware build must succeed")
        .expect("local-aware build must produce a plan");
    assert_eq!(plan.params_flat_width(), 2);
    assert_eq!(plan.result_flat_width(), 0);

    let resources = empty_resources();
    let mut ctx = ResourceCtx {
        resources: &resources,
        local_to_outer_res: None,
    };
    let inputs = vec![ComponentValue::Record(vec![
        ("x".to_string(), ComponentValue::U32(0x1234_5678)),
        ("y".to_string(), ComponentValue::S32(-42)),
    ])];
    let lowered = lower_via_plan(&plan, &inputs, &mut ctx)
        .expect("lower interface-local record via local-aware plan");
    assert_eq!(lowered.len(), plan.params_flat_width());
    let recovered = lift_params_via_plan(&plan, &lowered, &mut ctx)
        .expect("lift interface-local record via local-aware plan");
    assert_eq!(
        inputs, recovered,
        "interface-local record round-trip via local-aware plan"
    );
}

/// The `try_build` wrapper must be byte-identical to a
/// `try_build_with_local(_, _, None, None, None)` call.
#[test]
fn try_build_matches_try_build_with_local_none() {
    let mut comp = Component::empty(0);
    let name_a = comp.strings.intern("a");
    let rec_ty = TypeDef::Defined(DefValType::Record(
        vec![wasmcm_ir::RecordField {
            name: name_a,
            ty: ValType::Prim(PrimValType::U32),
        }]
        .into_boxed_slice(),
    ));
    comp.types.push(rec_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            0,
        )));

    let ft = func_ty(&mut comp, &[("r", ValType::Ref(TypeIdx(0)))], None);
    let base = MarshalPlan::try_build(&comp, &ft)
        .expect("build succeeds")
        .expect("plan covered");
    let aware = MarshalPlan::try_build_with_local(&comp, &ft, None, None, None)
        .expect("with_local(None) build succeeds")
        .expect("with_local(None) plan covered");
    assert_eq!(base.params_flat_width(), aware.params_flat_width());
    assert_eq!(base.result_flat_width(), aware.result_flat_width());
}

/// When a `TypeIdx` resolves in BOTH local and outer scopes, the
/// plan MUST prefer the local body.
#[test]
fn try_build_with_local_prefers_local_over_outer() {
    let mut comp = Component::empty(0);
    let outer_tuple = TypeDef::Defined(DefValType::Tuple(
        vec![
            ValType::Prim(PrimValType::F32),
            ValType::Prim(PrimValType::F32),
        ]
        .into_boxed_slice(),
    ));
    comp.types.push(outer_tuple);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            0,
        )));

    let local_u64 = TypeDef::Defined(DefValType::Prim(PrimValType::U64));
    let local_types: Vec<Option<TypeDef>> = alloc::vec![Some(local_u64)];

    let ft = func_ty(&mut comp, &[("v", ValType::Ref(TypeIdx(0)))], None);

    let outer_plan = MarshalPlan::try_build(&comp, &ft)
        .expect("outer build succeeds")
        .expect("outer plan covered");
    assert_eq!(outer_plan.params_flat_width(), 2);

    let local_plan = MarshalPlan::try_build_with_local(&comp, &ft, Some(&local_types), None, None)
        .expect("local build succeeds")
        .expect("local plan covered");
    assert_eq!(local_plan.params_flat_width(), 1);
}

/// R3-Lower G7 Phase 2: `own<T>` addressing an interface-local
/// slot resolves its `ResourceId` at build time (via the
/// sentinel local_to_outer preimage) and emits `LeafKind::OwnById`.
#[test]
fn try_build_with_local_phase2_bakes_resource_id_for_local_own() {
    let mut comp = Component::empty(0);
    let local_to_outer_res: Vec<Option<TypeIdx>> = alloc::vec![Some(TypeIdx(SUBRES_SYNTH_BASE))];
    let resources = empty_resources();

    let own_body = TypeDef::Defined(DefValType::Own(TypeIdx(0)));
    let local_types_with_own: Vec<Option<TypeDef>> = alloc::vec![None, Some(own_body)];
    let ft = func_ty(&mut comp, &[], Some(ValType::Ref(TypeIdx(1))));

    let plan = MarshalPlan::try_build_with_local(
        &comp,
        &ft,
        Some(&local_types_with_own),
        Some(&local_to_outer_res),
        Some(&resources),
    )
    .expect("Phase 2 build must not err")
    .expect(
        "Phase 2 MUST accept own<subresource> under interface scope — the id \
         resolves via local_to_outer sentinel to ResourceId(u32::MAX, 0)",
    );
    assert_eq!(plan.result_flat_width(), 1);
    assert_eq!(plan.params_flat_width(), 0);
}

/// Phase 2 refusal: no resolvable id → refuse cleanly.
#[test]
fn try_build_with_local_phase2_refuses_own_when_no_id_resolvable() {
    let mut comp = Component::empty(0);
    let local_types: Vec<Option<TypeDef>> =
        alloc::vec![None, Some(TypeDef::Defined(DefValType::Own(TypeIdx(0))))];
    let local_to_outer_res: Vec<Option<TypeIdx>> = alloc::vec![None, None];
    let resources = empty_resources();

    let ft = func_ty(&mut comp, &[], Some(ValType::Ref(TypeIdx(1))));

    let refused = MarshalPlan::try_build_with_local(
        &comp,
        &ft,
        Some(&local_types),
        Some(&local_to_outer_res),
        Some(&resources),
    )
    .expect("build must not err on Phase 2 refusal");
    assert!(
        refused.is_none(),
        "own<T> whose local target has no resolvable id MUST refuse"
    );
}

// ---------------------------------------------------------------
// R4.N Phase 1 (2026-08-13) — build-time acceptance for memfull
// leaves nested inside variant / option / result payloads. These
// assert the shape-classifier change only; the full round trip
// through a `MemfullCtx` is exercised by the
// `r4n_variant_payload_plan_counter.rs` integration test.
// ---------------------------------------------------------------

/// Register a `list<u8>` type at the next unused type index and
/// return its `TypeIdx`. Helper for the R4.N Phase 1 tests below.
fn register_list_u8(comp: &mut Component) -> TypeIdx {
    #[allow(clippy::cast_possible_truncation)]
    let idx = comp.types.len() as u32;
    let list_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Prim(
        PrimValType::U8,
    ))));
    comp.types.push(list_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            idx,
        )));
    TypeIdx(idx)
}

/// `option<list<u8>>` — previously an R4.N holdout; now accepted
/// by `try_build_memfull` and refused by the memfree
/// `try_build`.
#[test]
fn try_build_memfull_accepts_option_with_list_u8_payload() {
    let mut comp = Component::empty(0);
    let list_idx = register_list_u8(&mut comp);
    let opt_ty = TypeDef::Defined(DefValType::Option(alloc::boxed::Box::new(ValType::Ref(
        list_idx,
    ))));
    #[allow(clippy::cast_possible_truncation)]
    let opt_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(opt_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            opt_idx.0,
        )));
    let ft = func_ty(&mut comp, &[("in", ValType::Ref(opt_idx))], None);

    // Pre-R4.N (memfree): refuses.
    assert!(
        MarshalPlan::try_build(&comp, &ft)
            .expect("plan build never errors on well-typed IR")
            .is_none(),
        "memfree try_build must still refuse option<list<u8>>"
    );
    // R4.N Phase 1: try_build_memfull accepts.
    let plan = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
        .expect("plan build never errors on well-typed IR")
        .expect("R4.N Phase 1: option<list<u8>> now covered by try_build_memfull");
    assert!(
        plan.requires_memory(),
        "option<list<u8>> plan must mark requires_memory() so the mint routes through the memfull helpers"
    );
}

/// `result<list<u8>, string>` — the natural error-return shape for
/// `wasi:nn` `session::load(bytes) -> result<own<session>, string>`.
/// Both payload arms carry a memfull leaf.
#[test]
fn try_build_memfull_accepts_result_with_list_u8_and_string() {
    let mut comp = Component::empty(0);
    let list_idx = register_list_u8(&mut comp);
    let res_ty = TypeDef::Defined(DefValType::Result {
        ok: Some(alloc::boxed::Box::new(ValType::Ref(list_idx))),
        err: Some(alloc::boxed::Box::new(ValType::Prim(PrimValType::String))),
    });
    #[allow(clippy::cast_possible_truncation)]
    let res_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(res_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            res_idx.0,
        )));
    let ft = func_ty(
        &mut comp,
        &[("in", ValType::Ref(res_idx))],
        Some(ValType::Ref(res_idx)),
    );

    assert!(
        MarshalPlan::try_build(&comp, &ft)
            .expect("plan build never errors on well-typed IR")
            .is_none(),
        "memfree try_build must refuse result<list<u8>, string>"
    );
    let plan = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
        .expect("plan build never errors on well-typed IR")
        .expect("R4.N Phase 1: result<list<u8>, string> now covered");
    assert!(plan.requires_memory(), "requires_memory() must be true");
}

/// R4.N Phase 3 (2026-08-27) — `list<string>` acceptance under the
/// memfull entry point. The memfree `try_build` still refuses
/// (memfree lists never carry string elements: the element itself
/// is a memfull leaf). The memfull-enabled `try_build_memfull`
/// accepts and marks `requires_memory()` so mint routes through
/// the memfull helpers.
///
/// Fires the `wasi:nn` `list<string>` metadata surfaces (e.g. graph
/// output labels) and the WebGPU descriptor arms that carry per-slot
/// `list<string>` fields.
#[test]
fn try_build_memfull_accepts_list_string() {
    let mut comp = Component::empty(0);
    let list_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Prim(
        PrimValType::String,
    ))));
    #[allow(clippy::cast_possible_truncation)]
    let list_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(list_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            list_idx.0,
        )));
    let ft = func_ty(
        &mut comp,
        &[("names", ValType::Ref(list_idx))],
        Some(ValType::Prim(PrimValType::U32)),
    );
    assert!(
        MarshalPlan::try_build(&comp, &ft)
            .expect("plan build never errors on well-typed IR")
            .is_none(),
        "memfree try_build must refuse list<string> — the element is memfull"
    );
    let plan = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
        .expect("plan build never errors on well-typed IR")
        .expect("R4.N Phase 3: list<string> now covered by try_build_memfull");
    assert!(
        plan.requires_memory(),
        "list<string> plan must mark requires_memory() so mint routes through the memfull helpers"
    );
    // Params: [ptr, count] = 2 slots. Result: single i32 = 1 slot.
    assert_eq!(plan.params_flat_width(), 2);
    assert_eq!(plan.result_flat_width(), 1);
}

/// R4.N Phase 3 (2026-08-27) — `list<string>` under Utf16 encoding.
/// The encoding is baked at plan-build time (same discipline as
/// `LeafKind::String`), so a caller opting into Utf16 must see the
/// plan accept it without falling back to Utf8.
#[test]
fn try_build_memfull_accepts_list_string_utf16() {
    let mut comp = Component::empty(0);
    let list_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Prim(
        PrimValType::String,
    ))));
    #[allow(clippy::cast_possible_truncation)]
    let list_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(list_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            list_idx.0,
        )));
    let ft = func_ty(&mut comp, &[("names", ValType::Ref(list_idx))], None);
    let plan = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf16)
        .expect("plan build never errors on well-typed IR")
        .expect("Utf16-encoded list<string> is accepted");
    assert!(plan.requires_memory(), "requires_memory() must be true");
}

/// R4.N Phase 4 (2026-08-27) — `list<list<u8>>` acceptance under
/// the memfull entry point. The memfree `try_build` still refuses
/// (both `list<u8>` and its outer `list<list<u8>>` require memory).
/// The memfull-enabled `try_build_memfull` accepts and wraps the
/// inner `LeafKind::ListU8` as `LeafKind::ListList { inner: ListU8 }`
/// so the mint routes through the memfull helpers.
///
/// Fires the common batched-byte-buffer shape (e.g. per-token
/// byte payloads for a batched tokenizer output).
#[test]
fn try_build_memfull_accepts_list_list_u8() {
    let mut comp = Component::empty(0);
    let inner_idx = register_list_u8(&mut comp);
    // list<list<u8>> — outer list over the inner list type.
    let outer_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(
        inner_idx,
    ))));
    #[allow(clippy::cast_possible_truncation)]
    let outer_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(outer_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            outer_idx.0,
        )));
    let ft = func_ty(
        &mut comp,
        &[("batches", ValType::Ref(outer_idx))],
        Some(ValType::Prim(PrimValType::U32)),
    );
    assert!(
        MarshalPlan::try_build(&comp, &ft)
            .expect("plan build never errors on well-typed IR")
            .is_none(),
        "memfree try_build must refuse list<list<u8>> — the inner is memfull"
    );
    let plan = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
        .expect("plan build never errors on well-typed IR")
        .expect("R4.N Phase 4: list<list<u8>> now covered by try_build_memfull");
    assert!(
        plan.requires_memory(),
        "list<list<u8>> plan must mark requires_memory() so the mint routes memfull"
    );
    assert_eq!(plan.params_flat_width(), 2);
    assert_eq!(plan.result_flat_width(), 1);
}

/// R4.N Phase 4 — `list<list<u32>>` acceptance (scalar inner).
/// Fires shape-vector-per-batch shapes (e.g. `list<list<u32>>` for
/// N tensor shapes in a batch).
#[test]
fn try_build_memfull_accepts_list_list_scalar() {
    let mut comp = Component::empty(0);
    // Inner: list<u32>
    let inner_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Prim(
        PrimValType::U32,
    ))));
    #[allow(clippy::cast_possible_truncation)]
    let inner_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(inner_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            inner_idx.0,
        )));
    // Outer: list<list<u32>>
    let outer_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(
        inner_idx,
    ))));
    #[allow(clippy::cast_possible_truncation)]
    let outer_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(outer_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            outer_idx.0,
        )));
    let ft = func_ty(&mut comp, &[("shapes", ValType::Ref(outer_idx))], None);
    let plan = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
        .expect("plan build never errors")
        .expect("R4.N Phase 4: list<list<u32>> now covered");
    assert!(plan.requires_memory());
    assert_eq!(plan.params_flat_width(), 2);
}

/// R4.N Phase 4 — `list<list<f32>>` acceptance. Pins the specific
/// shape called out as the "load-bearing when TVM lane hits a
/// nested-list crossing" case in the backlog register (batched
/// f32 tensor rows for a per-sample decoder).  Same recursion as
/// the `list<list<u32>>` test above but with the shape the TVM
/// VITS-decoder emits.
#[test]
fn try_build_memfull_accepts_list_list_f32() {
    let mut comp = Component::empty(0);
    // Inner: list<f32>
    let inner_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Prim(
        PrimValType::F32,
    ))));
    #[allow(clippy::cast_possible_truncation)]
    let inner_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(inner_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            inner_idx.0,
        )));
    // Outer: list<list<f32>>
    let outer_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(
        inner_idx,
    ))));
    #[allow(clippy::cast_possible_truncation)]
    let outer_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(outer_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            outer_idx.0,
        )));
    let ft = func_ty(&mut comp, &[("rows", ValType::Ref(outer_idx))], None);
    let plan = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
        .expect("plan build never errors")
        .expect("R4.N Phase 4: list<list<f32>> covered (TVM VITS decoder shape)");
    assert!(plan.requires_memory());
    assert_eq!(plan.params_flat_width(), 2);
}

/// R4.N Phase 4 — `list<list<string>>` acceptance. The outer
/// `ListList` wraps the inner `ListString(encoding)` so a caller
/// with per-sample metadata (e.g. a batch of tag lists) round-trips.
#[test]
fn try_build_memfull_accepts_list_list_string() {
    let mut comp = Component::empty(0);
    // Inner: list<string>
    let inner_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Prim(
        PrimValType::String,
    ))));
    #[allow(clippy::cast_possible_truncation)]
    let inner_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(inner_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            inner_idx.0,
        )));
    // Outer: list<list<string>>
    let outer_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(
        inner_idx,
    ))));
    #[allow(clippy::cast_possible_truncation)]
    let outer_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(outer_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            outer_idx.0,
        )));
    let ft = func_ty(&mut comp, &[("tags", ValType::Ref(outer_idx))], None);
    let plan = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
        .expect("plan build never errors")
        .expect("R4.N Phase 4: list<list<string>> now covered");
    assert!(plan.requires_memory());
}

/// R4.N Phase 4b (2026-08-27) — fully-recursive nesting.
/// `list<list<list<u8>>>` (triply-nested) now lands via
/// `LeafKind::ListList { inner: Box<ListList { inner: Box<ListU8> }> }`.
/// The encode / decode helpers in `lower.rs` / `lift.rs` recurse into
/// themselves when they see an inner `ListList`, so arbitrary
/// nesting depth composes without new plan machinery. Regression-
/// guards Phase 4b's promotion of the Phase 4a guard test.
#[test]
fn try_build_memfull_accepts_list_list_list_via_phase_4b() {
    let mut comp = Component::empty(0);
    // Innermost: list<u8>
    let l0 = register_list_u8(&mut comp);
    // Middle: list<list<u8>>
    let l1_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(l0))));
    #[allow(clippy::cast_possible_truncation)]
    let l1 = TypeIdx(comp.types.len() as u32);
    comp.types.push(l1_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            l1.0,
        )));
    // Outer: list<list<list<u8>>>
    let l2_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(l1))));
    #[allow(clippy::cast_possible_truncation)]
    let l2 = TypeIdx(comp.types.len() as u32);
    comp.types.push(l2_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            l2.0,
        )));
    let ft = func_ty(&mut comp, &[("triply", ValType::Ref(l2))], None);
    let plan = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
        .expect("plan build never errors on well-typed IR")
        .expect("R4.N Phase 4b: list<list<list<u8>>> now covered by try_build_memfull");
    assert!(
        plan.requires_memory(),
        "list<list<list<u8>>> plan must mark requires_memory() so the mint \
         routes through the memfull helpers"
    );
    assert_eq!(plan.params_flat_width(), 2);
}

/// R4.N Phase 4b — arbitrary-depth composition. `list⁴<u32>`
/// (four-deep nesting over a scalar leaf) covers the same
/// recursion path as `list<list<list<u8>>>` above but through
/// `ListScalar`. Sanity-check that the recursion isn't
/// hard-coded to depth 3.
#[test]
fn try_build_memfull_accepts_four_deep_list_of_scalar() {
    let mut comp = Component::empty(0);
    // Innermost: list<u32>
    let inner_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Prim(
        PrimValType::U32,
    ))));
    #[allow(clippy::cast_possible_truncation)]
    let mut cur = TypeIdx(comp.types.len() as u32);
    comp.types.push(inner_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            cur.0,
        )));
    // Wrap 3 more times → list<list<list<list<u32>>>>
    for _ in 0..3 {
        let outer = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(cur))));
        #[allow(clippy::cast_possible_truncation)]
        let outer_idx = TypeIdx(comp.types.len() as u32);
        comp.types.push(outer);
        comp.types_by_idx
            .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
                outer_idx.0,
            )));
        cur = outer_idx;
    }
    let ft = func_ty(&mut comp, &[("nested", ValType::Ref(cur))], None);
    let plan = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
        .expect("plan build never errors")
        .expect("R4.N Phase 4b: arbitrary-depth list<T> nesting covered");
    assert!(plan.requires_memory());
}

/// R4.N Phase 5a (2026-08-27) — `list<record<{scalar fields}>>`
/// acceptance. The memfree `try_build` refuses (the outer list is
/// memfull). The memfull-enabled `try_build_memfull` accepts and
/// wraps the record as `LeafKind::ListRecord { fields, elem_size,
/// elem_align }` with each field's layout baked at build time so
/// the executor pays no layout math per element.
#[test]
fn try_build_memfull_accepts_list_record_of_scalars() {
    let mut comp = Component::empty(0);
    let f_a = comp.strings.intern("a");
    let f_b = comp.strings.intern("b");
    let rec_ty = TypeDef::Defined(DefValType::Record(alloc::boxed::Box::from([
        wasmcm_ir::RecordField {
            name: f_a,
            ty: ValType::Prim(PrimValType::U32),
        },
        wasmcm_ir::RecordField {
            name: f_b,
            ty: ValType::Prim(PrimValType::U8),
        },
    ])));
    #[allow(clippy::cast_possible_truncation)]
    let rec_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(rec_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            rec_idx.0,
        )));
    let list_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(
        rec_idx,
    ))));
    #[allow(clippy::cast_possible_truncation)]
    let list_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(list_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            list_idx.0,
        )));
    let ft = func_ty(&mut comp, &[("recs", ValType::Ref(list_idx))], None);
    assert!(
        MarshalPlan::try_build(&comp, &ft)
            .expect("plan build never errors on well-typed IR")
            .is_none(),
        "memfree try_build must refuse list<record> — outer list is memfull"
    );
    let plan = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
        .expect("plan build never errors")
        .expect("R4.N Phase 5a: list<record<{u32, u8}>> now covered");
    assert!(plan.requires_memory());
    assert_eq!(plan.params_flat_width(), 2);
}

/// R4.N Phase 5a — refusal when a record field is `string` (memfull
/// scalar, but not a trivially-copyable one). Interpreter fallback
/// takes over. Phase 5b territory.
#[test]
fn try_build_memfull_refuses_list_record_with_string_field() {
    let mut comp = Component::empty(0);
    let f_name = comp.strings.intern("name");
    let f_id = comp.strings.intern("id");
    let rec_ty = TypeDef::Defined(DefValType::Record(alloc::boxed::Box::from([
        wasmcm_ir::RecordField {
            name: f_name,
            ty: ValType::Prim(PrimValType::String),
        },
        wasmcm_ir::RecordField {
            name: f_id,
            ty: ValType::Prim(PrimValType::U32),
        },
    ])));
    #[allow(clippy::cast_possible_truncation)]
    let rec_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(rec_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            rec_idx.0,
        )));
    let list_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(
        rec_idx,
    ))));
    #[allow(clippy::cast_possible_truncation)]
    let list_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(list_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            list_idx.0,
        )));
    let ft = func_ty(&mut comp, &[("recs", ValType::Ref(list_idx))], None);
    let refused = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
        .expect("plan build never errors on well-typed IR");
    assert!(
        refused.is_none(),
        "Phase 5a scope is scalar-only fields; string field must refuse so \
         the interpreter takes over. Phase 5b will lift this restriction."
    );
}

/// R4.N Phase 5b (2026-08-27) — `list<tuple<{scalar elements}>>`
/// acceptance. Positional sibling of Phase 5a's `list<record>`
/// acceptance. Memfree `try_build` refuses (outer list is memfull).
/// Memfull `try_build_memfull` accepts and wraps as
/// `LeafKind::ListTuple { elements, elem_size, elem_align }` with
/// each element's layout baked at build time — no per-element
/// layout math at execute time.
#[test]
fn try_build_memfull_accepts_list_tuple_of_scalars() {
    let mut comp = Component::empty(0);
    let tup_ty = TypeDef::Defined(DefValType::Tuple(alloc::boxed::Box::from([
        ValType::Prim(PrimValType::U32),
        ValType::Prim(PrimValType::U8),
    ])));
    #[allow(clippy::cast_possible_truncation)]
    let tup_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(tup_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            tup_idx.0,
        )));
    let list_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(
        tup_idx,
    ))));
    #[allow(clippy::cast_possible_truncation)]
    let list_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(list_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            list_idx.0,
        )));
    let ft = func_ty(&mut comp, &[("tups", ValType::Ref(list_idx))], None);
    assert!(
        MarshalPlan::try_build(&comp, &ft)
            .expect("plan build never errors on well-typed IR")
            .is_none(),
        "memfree try_build must refuse list<tuple> — outer list is memfull"
    );
    let plan = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
        .expect("plan build never errors")
        .expect("R4.N Phase 5b: list<tuple<{u32, u8}>> now covered");
    assert!(plan.requires_memory());
    assert_eq!(plan.params_flat_width(), 2);
}

/// R4.N Phase 5b — refusal when a tuple element is `string`.
/// Interpreter fallback takes over. Future phase territory.
#[test]
fn try_build_memfull_refuses_list_tuple_with_string_element() {
    let mut comp = Component::empty(0);
    let tup_ty = TypeDef::Defined(DefValType::Tuple(alloc::boxed::Box::from([
        ValType::Prim(PrimValType::String),
        ValType::Prim(PrimValType::U32),
    ])));
    #[allow(clippy::cast_possible_truncation)]
    let tup_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(tup_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            tup_idx.0,
        )));
    let list_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(
        tup_idx,
    ))));
    #[allow(clippy::cast_possible_truncation)]
    let list_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(list_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            list_idx.0,
        )));
    let ft = func_ty(&mut comp, &[("tups", ValType::Ref(list_idx))], None);
    let refused = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
        .expect("plan build never errors on well-typed IR");
    assert!(
        refused.is_none(),
        "Phase 5b scope is scalar-only elements; string element must refuse \
         so the interpreter takes over."
    );
}

/// `variant { text(string), count(u32) }` — mixed memfull /
/// memfree cases join to `[i32 disc, i64 slot0]` (the string's ptr
/// I32 widens to fit the u32 case's I32 payload joined against the
/// string's second slot). Round-trip on the same-discriminant arm
/// is byte-lossless.
#[test]
fn try_build_memfull_accepts_variant_with_string_case() {
    let mut comp = Component::empty(0);
    let case_text = comp.strings.intern("text");
    let case_count = comp.strings.intern("count");
    let var_ty = TypeDef::Defined(DefValType::Variant(
        alloc::vec![
            wasmcm_ir::VariantCase {
                name: case_text,
                ty: Some(ValType::Prim(PrimValType::String)),
                refines: None,
            },
            wasmcm_ir::VariantCase {
                name: case_count,
                ty: Some(ValType::Prim(PrimValType::U32)),
                refines: None,
            },
        ]
        .into_boxed_slice(),
    ));
    #[allow(clippy::cast_possible_truncation)]
    let var_idx = TypeIdx(comp.types.len() as u32);
    comp.types.push(var_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            var_idx.0,
        )));
    let ft = func_ty(&mut comp, &[("v", ValType::Ref(var_idx))], None);

    assert!(
        MarshalPlan::try_build(&comp, &ft)
            .expect("plan build never errors")
            .is_none(),
        "memfree try_build must refuse variant carrying a string case"
    );
    let plan = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
        .expect("plan build never errors")
        .expect("R4.N Phase 1: variant with memfull case now covered");
    assert!(plan.requires_memory(), "requires_memory() must be true");
}

// ---------------------------------------------------------------
// R4.N Phase 2 (2026-08-14) — build-time acceptance for
// `list<own<T>>` under the G7 baked-ResourceId path. Assert the
// shape-classifier change only; the full round trip through a
// `MemfullCtx` is exercised by the
// `r4n_list_own_plan_counter.rs` integration test.
// ---------------------------------------------------------------

/// Register a `TypeDef::Resource(ResourceType::Defined)` at the
/// next unused index and return its `TypeIdx`. Helper for the
/// R4.N Phase 2 tests below. The `id` scope stays inside the
/// non-imported range (`component_scope != u32::MAX`) so the
/// executor's `wire_of_by_id` / `adopt_wire_handle_by_id` path
/// takes the defined-arm branch (matching the trampoline site
/// this test targets).
fn register_defined_resource(comp: &mut Component, id_slot: u32) -> TypeIdx {
    use wasmcm_ir::{DefinedResource, ResourceId, ResourceType};
    #[allow(clippy::cast_possible_truncation)]
    let idx = comp.types.len() as u32;
    let td = TypeDef::Resource(ResourceType::Defined(DefinedResource {
        id: ResourceId::new(0, id_slot),
        rep: wasmcm_ir::CoreValType::I32,
        dtor: None,
    }));
    comp.types.push(td);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            idx,
        )));
    TypeIdx(idx)
}

/// Register a `list<own<T>>` type at the next unused index. Helper.
fn register_list_own(comp: &mut Component, own_target: TypeIdx) -> TypeIdx {
    #[allow(clippy::cast_possible_truncation)]
    let own_idx = comp.types.len() as u32;
    let own_ty = TypeDef::Defined(DefValType::Own(own_target));
    comp.types.push(own_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            own_idx,
        )));
    #[allow(clippy::cast_possible_truncation)]
    let list_idx = comp.types.len() as u32;
    let list_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(
        TypeIdx(own_idx),
    ))));
    comp.types.push(list_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            list_idx,
        )));
    TypeIdx(list_idx)
}

/// R4.N Phase 2b (2026-08-14) helper: register a `list<borrow<T>>`
/// type at the next unused index. Sibling of `register_list_own`.
fn register_list_borrow(comp: &mut Component, borrow_target: TypeIdx) -> TypeIdx {
    #[allow(clippy::cast_possible_truncation)]
    let borrow_idx = comp.types.len() as u32;
    let borrow_ty = TypeDef::Defined(DefValType::Borrow(borrow_target));
    comp.types.push(borrow_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            borrow_idx,
        )));
    #[allow(clippy::cast_possible_truncation)]
    let list_idx = comp.types.len() as u32;
    let list_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(
        TypeIdx(borrow_idx),
    ))));
    comp.types.push(list_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            list_idx,
        )));
    TypeIdx(list_idx)
}

/// `func(handles: list<own<T>>) -> u32` under the G7 baked-ResourceId
/// path. `try_build_memfull_with_local` accepts and the built plan
/// marks `requires_memory` (the executor needs `MemfullCtx` to
/// read / write the per-element handle buffer in guest memory).
///
/// The `try_build` (outer-only, memfree) and `try_build_memfull`
/// (memfull but no local_types) paths BOTH refuse — Phase 2's
/// coverage is scoped to the trampoline path only, matching the
/// baked-ResourceId `OwnById` leaf's discipline.
#[test]
fn try_build_memfull_with_local_accepts_list_own() {
    let mut comp = Component::empty(0);
    let res_idx = register_defined_resource(&mut comp, 0);
    let list_own_idx = register_list_own(&mut comp, res_idx);
    // Local types slot 0 → the resource body. Slot 1 → own<0>.
    // Slot 2 → list<own<0>>. Match by outer index; the plan builder
    // consults `local_types` first when resolving Refs.
    let local_types: Vec<Option<TypeDef>> = alloc::vec![
        Some(TypeDef::clone(comp.types.get(res_idx.0 as usize).unwrap())),
        Some(TypeDef::clone(
            comp.types.get(res_idx.0 as usize + 1).unwrap()
        )),
        Some(TypeDef::clone(
            comp.types.get(list_own_idx.0 as usize).unwrap()
        )),
    ];
    let resources = empty_resources();
    let ft = func_ty(
        &mut comp,
        &[("handles", ValType::Ref(list_own_idx))],
        Some(ValType::Prim(PrimValType::U32)),
    );
    // Pre-Phase-2 (memfree, outer-only): refuses.
    assert!(
        MarshalPlan::try_build(&comp, &ft)
            .expect("plan build never errors on well-typed IR")
            .is_none(),
        "memfree try_build must still refuse list<own<T>>"
    );
    // Memfull without local_types: still refuses (the baked-id path
    // requires the interface's local type space).
    assert!(
        MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
            .expect("plan build never errors on well-typed IR")
            .is_none(),
        "memfull try_build (no local_types) must refuse list<own<T>>; \
         baked-ResourceId path requires local_types"
    );
    // R4.N Phase 2: try_build_memfull_with_local accepts.
    let plan = MarshalPlan::try_build_memfull_with_local(
        &comp,
        &ft,
        StringEncoding::Utf8,
        Some(&local_types),
        None,
        Some(&resources),
    )
    .expect("plan build never errors on well-typed IR")
    .expect(
        "R4.N Phase 2: list<own<T>> now covered by try_build_memfull_with_local under \
         the baked-ResourceId path",
    );
    assert!(
        plan.requires_memory(),
        "list<own<T>> plan must mark requires_memory() so the mint routes through \
         the memfull helpers"
    );
    // The wire is [ptr, count] for the params side + [i32 checksum]
    // for the result — 2 + 1 = 3 flat slots split as (2, 1).
    assert_eq!(plan.params_flat_width(), 2);
    assert_eq!(plan.result_flat_width(), 1);
}

/// Phase 2 refusal: `list<own<T>>` where the target `own<T>`'s
/// `ResourceId` cannot resolve (no local body, no local_to_outer
/// preimage, no outer `resources.resource_id` hit) must refuse
/// cleanly so the interpreter takes over. Mirrors the bare `Own`
/// leaf's Phase 2 refusal discipline (see
/// [`try_build_with_local_phase2_refuses_own_when_no_id_resolvable`]).
#[test]
fn try_build_memfull_with_local_refuses_list_own_when_no_id_resolvable() {
    let mut comp = Component::empty(0);
    // Type 0: own<TypeIdx(99)> where 99 has no local body and no
    // outer resolution.
    let own_ty = TypeDef::Defined(DefValType::Own(TypeIdx(99)));
    comp.types.push(own_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            0,
        )));
    // Type 1: list<own<99>>.
    let list_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(
        TypeIdx(0),
    ))));
    comp.types.push(list_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            1,
        )));
    let list_idx = TypeIdx(1);
    // local_types populated (activates the G7 baked-id path) but
    // no resource body at slot 99.
    let mut local_types: Vec<Option<TypeDef>> = alloc::vec![None; 100];
    // Slot 0 = own<99>; slot 1 = list<own<99>>. The plan reads
    // both when resolving.
    local_types[0] = Some(TypeDef::Defined(DefValType::Own(TypeIdx(99))));
    local_types[1] = Some(TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(
        ValType::Ref(TypeIdx(0)),
    ))));
    let resources = empty_resources();
    let ft = func_ty(&mut comp, &[("h", ValType::Ref(list_idx))], None);
    let refused = MarshalPlan::try_build_memfull_with_local(
        &comp,
        &ft,
        StringEncoding::Utf8,
        Some(&local_types),
        None,
        Some(&resources),
    )
    .expect("plan build must not err on Phase 2 refusal");
    assert!(
        refused.is_none(),
        "list<own<T>> whose target has no resolvable ResourceId MUST refuse"
    );
}

/// G12 discipline (post-B1.1): every LeafKind variant that
/// `push_list_ops` can emit MUST be sized correctly by
/// `leaf_flat_width`. If the ListOwn / ListBorrow variants are
/// landed but their widths aren't added, the plan's
/// `params_flat_width` / `result_flat_width` counters go stale
/// and the mint-time wire-arity check misses the mismatch. This
/// test regression-guards that every list-family leaf reports
/// width 2.
#[test]
fn leaf_flat_width_list_family_is_two() {
    use wasmcm_ir::ResourceId;
    assert_eq!(leaf_flat_width(&LeafKind::ListU8), 2);
    assert_eq!(leaf_flat_width(&LeafKind::String(StringEncoding::Utf8)), 2);
    assert_eq!(
        leaf_flat_width(&LeafKind::ListScalar {
            elem_prim: PrimValType::U32,
            elem_size: 4,
            elem_align: 4,
        }),
        2
    );
    assert_eq!(
        leaf_flat_width(&LeafKind::ListOwn {
            resource_id: ResourceId::new(0, 0),
        }),
        2
    );
    assert_eq!(
        leaf_flat_width(&LeafKind::ListBorrow {
            resource_id: ResourceId::new(0, 0),
        }),
        2
    );
    // R4.N Phase 3 (2026-08-27) list<string> — same 2-slot wire
    // header as siblings (per-element strings are packed in the
    // heap buffer at `ptr`, not on the flat wire).
    assert_eq!(
        leaf_flat_width(&LeafKind::ListString(StringEncoding::Utf8)),
        2
    );
    assert_eq!(
        leaf_flat_width(&LeafKind::ListString(StringEncoding::Utf16)),
        2
    );
    // R4.N Phase 4 (2026-08-27) list<list<T>> — same 2-slot outer
    // wire header regardless of what's inside; per-element inner
    // headers are packed in the heap buffer at `ptr`, not on the
    // flat wire.
    assert_eq!(
        leaf_flat_width(&LeafKind::ListList {
            inner: alloc::boxed::Box::new(LeafKind::ListU8),
        }),
        2
    );
    assert_eq!(
        leaf_flat_width(&LeafKind::ListList {
            inner: alloc::boxed::Box::new(LeafKind::ListString(StringEncoding::Utf8)),
        }),
        2
    );
    // R4.N Phase 5a (2026-08-27) list<record<{scalars}>> — same
    // 2-slot outer wire; per-element record bytes pack in the heap
    // buffer at `ptr` at `elem_size` stride, not on the flat wire.
    assert_eq!(
        leaf_flat_width(&LeafKind::ListRecord {
            fields: alloc::boxed::Box::from([super::RecordFieldPlan {
                label: alloc::string::String::from("x"),
                offset: 0,
                prim: PrimValType::U32,
            }]),
            elem_size: 4,
            elem_align: 4,
        }),
        2
    );
    // R4.N Phase 5b (2026-08-27) list<tuple<{scalars}>> — positional
    // sibling of ListRecord; same 2-slot outer wire.
    assert_eq!(
        leaf_flat_width(&LeafKind::ListTuple {
            elements: alloc::boxed::Box::from([super::TupleElementPlan {
                offset: 0,
                prim: PrimValType::U32,
            }]),
            elem_size: 4,
            elem_align: 4,
        }),
        2
    );
}

// ---------------------------------------------------------------
// R4.N Phase 2b (2026-08-14) — build-time acceptance for
// `list<borrow<T>>` under the G7 baked-ResourceId path. Mirrors
// the Phase 2 `list<own<T>>` acceptance tests above.
// ---------------------------------------------------------------

/// `func(handles: list<borrow<T>>) -> u32` under the G7 baked-ResourceId
/// path. `try_build_memfull_with_local` accepts and the built plan
/// marks `requires_memory` (the executor needs `MemfullCtx` to
/// read / write the per-element handle buffer in guest memory).
///
/// The `try_build` (outer-only, memfree) and `try_build_memfull`
/// (memfull but no local_types) paths BOTH refuse — Phase 2b's
/// coverage is scoped to the trampoline path only, matching the
/// baked-ResourceId `BorrowById` leaf's discipline and mirroring
/// Phase 2's `ListOwn` restrictions.
#[test]
fn try_build_memfull_with_local_accepts_list_borrow() {
    let mut comp = Component::empty(0);
    let res_idx = register_defined_resource(&mut comp, 0);
    let list_borrow_idx = register_list_borrow(&mut comp, res_idx);
    // Local types slot 0 → the resource body. Slot 1 → borrow<0>.
    // Slot 2 → list<borrow<0>>. Match by outer index; the plan builder
    // consults `local_types` first when resolving Refs.
    let local_types: Vec<Option<TypeDef>> = alloc::vec![
        Some(TypeDef::clone(comp.types.get(res_idx.0 as usize).unwrap())),
        Some(TypeDef::clone(
            comp.types.get(res_idx.0 as usize + 1).unwrap()
        )),
        Some(TypeDef::clone(
            comp.types.get(list_borrow_idx.0 as usize).unwrap()
        )),
    ];
    let resources = empty_resources();
    let ft = func_ty(
        &mut comp,
        &[("handles", ValType::Ref(list_borrow_idx))],
        Some(ValType::Prim(PrimValType::U32)),
    );
    // Pre-Phase-2b (memfree, outer-only): refuses.
    assert!(
        MarshalPlan::try_build(&comp, &ft)
            .expect("plan build never errors on well-typed IR")
            .is_none(),
        "memfree try_build must still refuse list<borrow<T>>"
    );
    // Memfull without local_types: still refuses (the baked-id path
    // requires the interface's local type space).
    assert!(
        MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
            .expect("plan build never errors on well-typed IR")
            .is_none(),
        "memfull try_build (no local_types) must refuse list<borrow<T>>; \
         baked-ResourceId path requires local_types"
    );
    // R4.N Phase 2b: try_build_memfull_with_local accepts.
    let plan = MarshalPlan::try_build_memfull_with_local(
        &comp,
        &ft,
        StringEncoding::Utf8,
        Some(&local_types),
        None,
        Some(&resources),
    )
    .expect("plan build never errors on well-typed IR")
    .expect(
        "R4.N Phase 2b: list<borrow<T>> now covered by try_build_memfull_with_local under \
         the baked-ResourceId path",
    );
    assert!(
        plan.requires_memory(),
        "list<borrow<T>> plan must mark requires_memory() so the mint routes through \
         the memfull helpers"
    );
    // Wire is [ptr, count] for the params side + [i32 checksum]
    // for the result — 2 + 1 = 3 flat slots split as (2, 1).
    assert_eq!(plan.params_flat_width(), 2);
    assert_eq!(plan.result_flat_width(), 1);
}

/// Phase 2b refusal: `list<borrow<T>>` where the target `borrow<T>`'s
/// `ResourceId` cannot resolve (no local body, no local_to_outer
/// preimage, no outer `resources.resource_id` hit) must refuse
/// cleanly so the interpreter takes over. Mirrors the Phase 2
/// `list<own<T>>` refusal discipline.
#[test]
fn try_build_memfull_with_local_refuses_list_borrow_when_no_id_resolvable() {
    let mut comp = Component::empty(0);
    // Type 0: borrow<TypeIdx(99)> where 99 has no local body and no
    // outer resolution.
    let borrow_ty = TypeDef::Defined(DefValType::Borrow(TypeIdx(99)));
    comp.types.push(borrow_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            0,
        )));
    // Type 1: list<borrow<99>>.
    let list_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(
        TypeIdx(0),
    ))));
    comp.types.push(list_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            1,
        )));
    let list_idx = TypeIdx(1);
    // local_types populated (activates the G7 baked-id path) but
    // no resource body at slot 99.
    let mut local_types: Vec<Option<TypeDef>> = alloc::vec![None; 100];
    // Slot 0 = borrow<99>; slot 1 = list<borrow<99>>. The plan reads
    // both when resolving.
    local_types[0] = Some(TypeDef::Defined(DefValType::Borrow(TypeIdx(99))));
    local_types[1] = Some(TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(
        ValType::Ref(TypeIdx(0)),
    ))));
    let resources = empty_resources();
    let ft = func_ty(&mut comp, &[("h", ValType::Ref(list_idx))], None);
    let refused = MarshalPlan::try_build_memfull_with_local(
        &comp,
        &ft,
        StringEncoding::Utf8,
        Some(&local_types),
        None,
        Some(&resources),
    )
    .expect("plan build must not err on Phase 2b refusal");
    assert!(
        refused.is_none(),
        "list<borrow<T>> whose target has no resolvable ResourceId MUST refuse"
    );
}

/// The G16 discipline check: a memfree variant/option/result must
/// keep building via the memfree `try_build`. The R4.N change
/// added a `List` arm to `flatten_def_local`; regression-guard
/// that this did not accidentally unlock the memfree path.
#[test]
fn try_build_memfree_still_covers_memfree_variant_payloads() {
    let mut comp = Component::empty(0);
    let opt_ty = TypeDef::Defined(DefValType::Option(alloc::boxed::Box::new(ValType::Prim(
        PrimValType::U32,
    ))));
    comp.types.push(opt_ty);
    comp.types_by_idx
        .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
            0,
        )));
    let opt_idx = TypeIdx(0);
    let ft = func_ty(&mut comp, &[("in", ValType::Ref(opt_idx))], None);
    let plan = MarshalPlan::try_build(&comp, &ft)
        .expect("plan builds")
        .expect("memfree option<u32> still covered by try_build");
    assert!(
        !plan.requires_memory(),
        "memfree plan must not spuriously flip requires_memory()"
    );
}
