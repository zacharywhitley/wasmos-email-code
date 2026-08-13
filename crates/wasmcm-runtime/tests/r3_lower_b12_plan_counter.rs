//! R3-Lower B1.2 (ADR-009 Phase 2) — plan-vs-fallback observability.
//!
//! Pins the fast-path wiring in
//! [`Runtime::mint_host_callback_handle_with_local`]: when a canon-lower
//! trampoline's signature classifies to the R3 plan's covered surface
//! (scalar / record / tuple / enum / flags / own / borrow), the closure
//! body dispatches through `plan::lift_params_via_plan` +
//! `plan::lower_result_via_plan` instead of the interpreter's
//! `marshal::lift_flat_component_value_memfree` /
//! `marshal::lower_flat_component_value_memfree` tree walk. When the
//! signature falls outside that surface (memory-mode leaf, variant with
//! only interface-local Refs, ...) the fallback path stays authoritative
//! and the symmetric counter bumps instead.
//!
//! The counters this suite reads
//! ([`Runtime::trampoline_plan_used_count`] +
//! [`Runtime::trampoline_plan_fallback_count`]) are R3-Lower's honest
//! observability wire — together they account for every `with_local`
//! trampoline invocation the runtime services. See ADR-009 §Phase 2.
//!
//! # Two shapes pinned
//!
//! 1. `record { count: u32, flag: bool } -> u64` — every leaf inside
//!    the R3 covered surface. Plan builds; fast-path counter bumps
//!    once per invocation; fallback counter stays zero.
//!
//! 2. `set_marshal_plan_enabled(false)` on the same shape — plan build
//!    is skipped at mint time; the interpreter fallback carries every
//!    call; only the fallback counter bumps. Proves the toggle is
//!    honored end-to-end and gives bench harnesses an A/B knob for
//!    isolating the R3-Lower contribution from the rest of the
//!    trampoline cost.

use std::collections::BTreeMap;

use std::sync::Arc;

use wasmcm_adapter_mock::MockEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_host_api::engine::HostEngine;
use wasmcm_host_api::value::Value;
use wasmcm_ir::instances::{Origin, ResolvedRef};
use wasmcm_ir::{
    Alias, Canon, CanonOpts, Component, ComponentTypeExtern, CoreFuncIdx, CoreInlineExport,
    CoreInstance, DefValType, ExternAttribute, ExternName, ExternType, FuncIdx, FuncType, Import,
    InstanceTypeBody, InstanceTypeDecl, PrimValType, RecordField, SortIdx, SortTag, TypeDef,
    TypeIdx, ValType,
};
use wasmcm_runtime::{HostCallbackDispatch, HostProviderId, ImportedInstance, Runtime};

/// Build a component whose sole component-level import is a host
/// interface `{ compute: func(record{count:u32,flag:bool}) -> u64 }`
/// and whose sole canon-lower produces the corresponding trampoline.
///
/// The record type is defined in the outer component's `types_by_idx`
/// (Origin::Definition), so `MarshalPlan::try_build` — which walks
/// `Ref(TypeIdx)` against `component.types_by_idx` — resolves it
/// cleanly. Every leaf (`u32`, `bool`, `u64`) is inside the R3 plan's
/// covered surface, so the plan builds and the fast path takes the
/// dispatch.
fn build_record_scalar_component() -> (Component, String) {
    let mut c = Component::empty(0);
    let name_count = c.strings.intern("count");
    let name_flag = c.strings.intern("flag");

    // Type 0: record { count: u32, flag: bool }
    c.types.push(TypeDef::Defined(DefValType::Record(Box::new([
        RecordField {
            name: name_count,
            ty: ValType::Prim(PrimValType::U32),
        },
        RecordField {
            name: name_flag,
            ty: ValType::Prim(PrimValType::Bool),
        },
    ]))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

    // Type 1: func (record) -> u64
    let arg_name = c.strings.intern("payload");
    c.types.push(TypeDef::Func(FuncType {
        params: Box::from([(arg_name, ValType::Ref(TypeIdx(0)))]),
        result: Some(ValType::Prim(PrimValType::U64)),
        is_async: false,
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));

    // Type 2: interface { compute: (record) -> u64 }
    let compute_name = c.strings.intern("compute");
    c.types.push(TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::Record(Box::new(
                [
                    RecordField {
                        name: name_count,
                        ty: ValType::Prim(PrimValType::U32),
                    },
                    RecordField {
                        name: name_flag,
                        ty: ValType::Prim(PrimValType::Bool),
                    },
                ],
            ))))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Func(FuncType {
                params: Box::from([(arg_name, ValType::Ref(TypeIdx(0)))]),
                result: Some(ValType::Prim(PrimValType::U64)),
                is_async: false,
            }))),
            InstanceTypeDecl::Export {
                name: compute_name,
                ty: ComponentTypeExtern::Func(TypeIdx(1)),
            },
        ]),
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(2)));

    let provider = "test:host/probe".to_string();
    c.imports.push(Import {
        name: ExternName {
            name: provider.clone().into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(2)),
    });
    c.instances_by_idx.push(ResolvedRef::new(Origin::Import(0)));

    c.aliases.push(Alias::InstanceExport {
        sort: SortTag::Func,
        instance: 0,
        name: compute_name,
    });
    c.funcs.push(ResolvedRef::new(Origin::Alias(0)));

    c.canon.push(Canon::Lower {
        func: FuncIdx(0),
        opts: CanonOpts::default(),
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Canon(0)));

    let lowered_name = c.strings.intern("compute-lowered");
    c.core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: lowered_name,
            target: SortIdx::CoreFunc(CoreFuncIdx(0)),
        }])));
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    (c, provider)
}

fn build_dispatch() -> HostCallbackDispatch {
    Arc::new(|_func_idx, args| {
        assert_eq!(args.len(), 1, "compute takes exactly one arg");
        let ComponentValue::Record(fields) = &args[0] else {
            panic!("expected Record arg, got {:?}", args[0]);
        };
        assert_eq!(fields.len(), 2);
        let count = match fields[0].1 {
            ComponentValue::U32(x) => x,
            ref other => panic!("expected U32 count, got {other:?}"),
        };
        let flag = match fields[1].1 {
            ComponentValue::Bool(b) => b,
            ref other => panic!("expected Bool flag, got {other:?}"),
        };
        let out = if flag {
            u64::from(count).saturating_mul(2)
        } else {
            u64::from(count)
        };
        Ok(vec![ComponentValue::U64(out)])
    })
}

/// Plan enabled (default) + R3-covered signature — every invocation
/// takes the fast path.  The two counters together account for every
/// `with_local` trampoline invocation.
#[test]
fn plan_covered_signature_bumps_used_counter() {
    let (component, provider) = build_record_scalar_component();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    assert!(
        rt.marshal_plan_enabled(),
        "plan must be enabled by default"
    );
    assert_eq!(rt.trampoline_plan_used_count(), 0);
    assert_eq!(rt.trampoline_plan_fallback_count(), 0);

    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        provider,
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(1),
            num_funcs: 1,
            dispatch: build_dispatch(),
            memory: None,
        },
    );
    let inst = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect("instantiate must succeed for R3-covered shape");

    let handle = inst
        .inline_core_func_handle_for_probe("compute-lowered")
        .expect("compute-lowered must be bound on the inline core instance");

    // Fire two calls with distinct inputs to prove the fast-path
    // counter bumps once per invocation (not once per instantiate).
    let out1 = rt
        .engine_mut()
        .call(handle, &[Value::I32(21), Value::I32(1)])
        .expect("first call succeeds");
    assert_eq!(out1, vec![Value::I64(42)], "flag=true doubles count");

    let out2 = rt
        .engine_mut()
        .call(handle, &[Value::I32(7), Value::I32(0)])
        .expect("second call succeeds");
    assert_eq!(out2, vec![Value::I64(7)], "flag=false returns count");

    assert_eq!(
        rt.trampoline_plan_used_count(),
        2,
        "plan-covered signature must dispatch through fast path — see \
         Runtime::mint_host_callback_handle_with_local"
    );
    assert_eq!(
        rt.trampoline_plan_fallback_count(),
        0,
        "no fallback expected when the plan build succeeds for the signature"
    );
}

/// `set_marshal_plan_enabled(false)` at mint time forces the closure to
/// capture `None` for the plan, so every call flows through the
/// interpreter fallback.  Byte-identical results (proven by the
/// dispatcher's own value assertions); only the counter distribution
/// differs.  Gives bench harnesses an A/B knob for isolating the
/// R3-Lower contribution.
#[test]
fn plan_disabled_at_mint_time_bumps_fallback_counter() {
    let (component, provider) = build_record_scalar_component();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    rt.set_marshal_plan_enabled(false);
    assert!(!rt.marshal_plan_enabled());

    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        provider,
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(1),
            num_funcs: 1,
            dispatch: build_dispatch(),
            memory: None,
        },
    );
    let inst = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect("instantiate must succeed with plan disabled");
    let handle = inst
        .inline_core_func_handle_for_probe("compute-lowered")
        .expect("compute-lowered must be bound");

    let out = rt
        .engine_mut()
        .call(handle, &[Value::I32(9), Value::I32(1)])
        .expect("call succeeds");
    assert_eq!(
        out,
        vec![Value::I64(18)],
        "fallback path must return byte-identical result to fast path"
    );

    assert_eq!(
        rt.trampoline_plan_used_count(),
        0,
        "fast-path counter stays zero when the plan was disabled at mint time"
    );
    assert_eq!(
        rt.trampoline_plan_fallback_count(),
        1,
        "fallback counter must bump when plan is disabled"
    );
}
