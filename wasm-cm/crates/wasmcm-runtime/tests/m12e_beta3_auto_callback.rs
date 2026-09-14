//! M12e-beta.3 — fully-automatic `opts.callback` invocation on
//! `canon lower`.
//!
//! Beta.2 landed the widening prerequisites: `opts.callback` on canon
//! lift binds at instantiate time, and a scheduler-aware embedder can
//! read the resolved handle via [`RuntimeInstance::lift_callback_handle`]
//! and drive it manually from an `AsyncScheduler::spawn_with_callback`
//! completion hook.
//!
//! Beta.3 closes the last gap: when the guest calls an async import
//! whose `canon lower` declared `opts.callback = Some(F)`, the
//! synthesized trampoline fires `F` automatically via
//! [`wasmcm_host_api::HostEngine::call`] after the underlying host
//! dispatch returns. No host cooperation beyond the classic
//! HostCallback dispatcher registration is required.
//!
//! # What this file pins
//!
//! - The engine surface: [`wasmcm_host_api::HostFuncCallbackAsync`] +
//!   [`wasmcm_host_api::HostEngine::create_host_func_async`] widening
//!   is reachable through the runtime's canon-lower synth path.
//! - The Canon::Lower routing: `synthesize_canon_lower_func` now
//!   resolves `opts.callback` (a `CoreFuncIdx`) against the component's
//!   core-instance space, threads the resolved [`FuncHandle`] to
//!   [`mint_host_callback_handle_async`], and routes the trampoline
//!   through the async engine surface rather than the sync
//!   `create_host_func`.
//! - The trampoline body: after the host dispatch returns, the callback
//!   is invoked with the CM-spec-defined
//!   `[event: i32, waitable: i32, payload: i32]` arg tuple.
//!
//! # What is deferred
//!
//! - Real fiber scheduling. Beta.3 fires the callback synchronously
//!   inside the guest's `engine.call` on the imported func. Beta.4 will
//!   layer the fiber wire on top — the widening in this milestone is
//!   what makes that possible.
//! - Subtask table + real event/waitable/payload values. Beta.3 uses
//!   `(SUBTASK=1, 0, 0)`; a subtask table landing will fill the
//!   waitable + payload words in without a callback-signature break.
//! - Memory-mode signatures under `opts.callback`. Refused with a
//!   dedicated diagnostic; ext-callback marshalling + async is a
//!   follow-up.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use wasmcm_adapter_mock::MockEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_host_api::engine::HostEngine;
use wasmcm_host_api::value::{FuncType as CoreFuncType, ValType as CoreValType};
use wasmcm_host_api::Value;
use wasmcm_ir::instances::{Origin, ResolvedRef};
use wasmcm_ir::{
    Alias, Canon, CanonOpts, Component, ComponentTypeExtern, CoreFuncIdx, CoreInlineExport,
    CoreInstance, CoreModule, ExternAttribute, ExternName, ExternType, FuncIdx, FuncType, Import,
    InstanceTypeBody, InstanceTypeDecl, PrimValType, SortIdx, SortTag, TypeDef, TypeIdx, ValType,
};
use wasmcm_runtime::{HostCallbackDispatch, HostProviderId, ImportedInstance, Runtime};

/// The mock module bytes we register with the engine. The mock's
/// descriptor lookup keys off the bytes, so a distinct string keeps
/// this test's descriptor separate from other tests' descriptors.
const CALLBACK_MODULE_BYTES: &[u8] = b"M12E_BETA3_CALLBACK_MODULE";

/// Register a mock module that exports one core func named
/// `on-complete` matching the CM async-callback signature
/// `[i32, i32, i32] -> [i32]`. The body increments the shared counter
/// and records the observed args so the test can assert what the
/// trampoline actually passed.
fn register_callback_module(
    engine: &MockEngine,
    counter: Arc<AtomicU32>,
    observed_args: Arc<Mutex<Vec<(i32, i32, i32)>>>,
) {
    use wasmcm_adapter_mock::module::{
        ExportDecl, ExportSpec, MockFnBody, MockFunc, ModuleDescriptor,
    };
    let ty = CoreFuncType {
        params: vec![CoreValType::I32, CoreValType::I32, CoreValType::I32],
        results: vec![CoreValType::I32],
    };
    let counter_c = counter.clone();
    let obs_c = observed_args.clone();
    let body: MockFnBody = Arc::new(move |_ctx, args| {
        let ev = match args[0] {
            Value::I32(x) => x,
            _ => panic!("expected i32 event"),
        };
        let w = match args[1] {
            Value::I32(x) => x,
            _ => panic!("expected i32 waitable"),
        };
        let p = match args[2] {
            Value::I32(x) => x,
            _ => panic!("expected i32 payload"),
        };
        obs_c.lock().unwrap().push((ev, w, p));
        counter_c.fetch_add(1, Ordering::SeqCst);
        // Per the CM async-callback contract the callback returns an
        // i32 code word; the trampoline discards it. Return 0.
        Ok(vec![Value::I32(0)])
    });
    let descriptor = ModuleDescriptor {
        imports: vec![],
        exports: vec![ExportDecl {
            name: "on-complete".into(),
            spec: ExportSpec::Func(MockFunc { ty, body }),
        }],
        start: None,
    };
    engine.register_module(CALLBACK_MODULE_BYTES.to_vec(), descriptor);
}

// -----------------------------------------------------------------------------
// End-to-end: canon lower with opts.callback set auto-fires the
// resolved core func after the host dispatch returns.
// -----------------------------------------------------------------------------

/// Build a component whose canon lower declares
/// `opts.callback = Some(F)` where `F` aliases into a real core-
/// instance export. Instantiate it against a HostCallback dispatcher,
/// invoke the synthesized trampoline, and assert:
///
/// - The host dispatcher was invoked once.
/// - The callback core func was invoked exactly once after.
/// - The callback observed the spec's `[event, waitable, payload]`
///   argument tuple.
#[test]
fn m12e_beta3_canon_lower_with_opts_callback_auto_fires() {
    let (component, provider) = build_async_import_with_callback_component();
    let engine = MockEngine::new();
    // ADR-015 INV-3 (Gap E): the async-callback trampoline synthesised
    // by `mint_host_callback_handle_async` fires the callback via a
    // sync re-entry of `engine.call` from inside the outer trampoline
    // body. That is CM-legal only when the backing engine reports
    // `caller_mediated_call = true`. Mock's default is `false` — flip
    // it explicitly for this test since we DO drive the callback path
    // and want the mock to behave as if it exposed the surface.
    let mut caps = engine.engine_capabilities();
    caps.caller_mediated_call = true;
    engine.set_capabilities(caps);
    let callback_counter = Arc::new(AtomicU32::new(0));
    let observed_args: Arc<Mutex<Vec<(i32, i32, i32)>>> = Arc::new(Mutex::new(Vec::new()));
    register_callback_module(&engine, callback_counter.clone(), observed_args.clone());
    let mut rt = Runtime::new(engine);

    let dispatch_counter = Arc::new(AtomicU32::new(0));
    let dc = dispatch_counter.clone();
    let dispatch: HostCallbackDispatch = Arc::new(move |_func_idx, args| {
        dc.fetch_add(1, Ordering::SeqCst);
        // perform(u32) -> u32 shape — echo the arg doubled.
        assert_eq!(args.len(), 1);
        let n = match args[0] {
            ComponentValue::U32(x) => x,
            ref other => panic!("expected U32 arg, got {other:?}"),
        };
        Ok(vec![ComponentValue::U32(n.saturating_mul(2))])
    });

    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        provider,
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(1),
            num_funcs: 1,
            dispatch,
            memory: None,
        },
    );

    let inst = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect(
            "M12e-beta.3: canon-lower with opts.callback must instantiate now that \
         the async widening is landed",
        );

    // Fetch the trampoline handle and invoke it end-to-end.
    let handle = inst
        .inline_core_func_handle_for_probe("perform-lowered")
        .expect("perform-lowered must be bound on the inline core instance");

    // Sanity: neither counter has fired yet.
    assert_eq!(dispatch_counter.load(Ordering::SeqCst), 0);
    assert_eq!(callback_counter.load(Ordering::SeqCst), 0);

    let out = rt
        .engine_mut()
        .call(handle, &[Value::I32(21)])
        .expect("M12e-beta.3: end-to-end async-callback trampoline call must succeed");

    // The trampoline returned the doubled value: 21 * 2 = 42.
    assert_eq!(out, vec![Value::I32(42)]);

    // The host dispatcher fired once.
    assert_eq!(dispatch_counter.load(Ordering::SeqCst), 1);

    // The callback fired exactly once — this is the M12e-beta.3
    // deliverable: no host cooperation between "the guest called the
    // async import" and "the opts.callback FuncHandle ran".
    assert_eq!(
        callback_counter.load(Ordering::SeqCst),
        1,
        "opts.callback must auto-fire on the guest's async-import return",
    );

    // The callback observed the CM-spec-defined [event, waitable,
    // payload] tuple. Beta.3 uses SUBTASK=1 with placeholder
    // waitable/payload words.
    let observed = observed_args.lock().unwrap().clone();
    assert_eq!(observed.len(), 1);
    assert_eq!(observed[0].0, 1, "event should be SUBTASK (1)");
    assert_eq!(
        observed[0].1, 0,
        "waitable placeholder (beta.4 subtask table)"
    );
    assert_eq!(
        observed[0].2, 0,
        "payload placeholder (beta.4 subtask table)"
    );
}

// -----------------------------------------------------------------------------
// Regression: canon lower WITHOUT opts.callback still uses the classic
// sync trampoline path (create_host_func). The async widening must not
// alter behaviour for the beta.2-and-earlier callers.
// -----------------------------------------------------------------------------

#[test]
fn m12e_beta3_canon_lower_without_opts_callback_stays_sync() {
    let (component, provider) = build_async_import_without_callback_component();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);

    let dispatch_counter = Arc::new(AtomicU32::new(0));
    let dc = dispatch_counter.clone();
    let dispatch: HostCallbackDispatch = Arc::new(move |_func_idx, args| {
        dc.fetch_add(1, Ordering::SeqCst);
        assert_eq!(args.len(), 1);
        let n = match args[0] {
            ComponentValue::U32(x) => x,
            ref other => panic!("expected U32 arg, got {other:?}"),
        };
        Ok(vec![ComponentValue::U32(n.saturating_mul(2))])
    });

    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        provider,
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(1),
            num_funcs: 1,
            dispatch,
            memory: None,
        },
    );

    let inst = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect("baseline canon-lower must still instantiate");

    let handle = inst
        .inline_core_func_handle_for_probe("perform-lowered")
        .expect("perform-lowered must be bound");

    let out = rt
        .engine_mut()
        .call(handle, &[Value::I32(7)])
        .expect("baseline trampoline call must succeed");

    assert_eq!(out, vec![Value::I32(14)]);
    assert_eq!(dispatch_counter.load(Ordering::SeqCst), 1);
}

// -----------------------------------------------------------------------------
// Component builders.
// -----------------------------------------------------------------------------

/// Build a component with a single-func async import + a canon lower
/// declaring `opts.callback = Some(F)` where `F` aliases into a real
/// core-instance export.
fn build_async_import_with_callback_component() -> (Component, String) {
    let mut c = Component::empty(0);

    // Type 0: func (u32) -> u32 — the imported func's signature.
    let arg_name = c.strings.intern("n");
    let func_ty = TypeDef::Func(FuncType {
        params: Box::from([(arg_name, ValType::Prim(PrimValType::U32))]),
        result: Some(ValType::Prim(PrimValType::U32)),
        is_async: true,
    });
    c.types.push(func_ty);
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

    // Type 1: interface { perform: (u32) -> u32 }
    let perform_name = c.strings.intern("perform");
    let iface_ty = TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(TypeDef::Func(FuncType {
                params: Box::from([(arg_name, ValType::Prim(PrimValType::U32))]),
                result: Some(ValType::Prim(PrimValType::U32)),
                is_async: true,
            }))),
            InstanceTypeDecl::Export {
                name: perform_name,
                ty: ComponentTypeExtern::Func(TypeIdx(0)),
            },
        ]),
    });
    c.types.push(iface_ty);
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));

    // Register the callback module in the core-module space + a
    // core-instance-instantiate of it. The callback core func aliases
    // out of this instance under "on-complete".
    c.core_modules.push(CoreModule {
        bytes: Arc::from(CALLBACK_MODULE_BYTES),
    });
    c.core_modules_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));
    c.core_instances.push(CoreInstance::Instantiate {
        module: wasmcm_ir::CoreModuleIdx(0),
        args: Box::from([] as [wasmcm_ir::CoreInstantiateArg; 0]),
    });
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    let on_complete_str = c.strings.intern("on-complete");
    c.aliases.push(Alias::CoreInstanceExport {
        sort: SortTag::CoreFunc,
        instance: 0,
        name: on_complete_str,
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Alias(0))); // core-func[0] = callback

    // Now the async import.
    let provider = "test:host/probe".to_string();
    c.imports.push(Import {
        name: ExternName {
            name: provider.clone().into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(1)),
    });
    c.instances_by_idx.push(ResolvedRef::new(Origin::Import(0)));

    c.aliases.push(Alias::InstanceExport {
        sort: SortTag::Func,
        instance: 0,
        name: perform_name,
    });
    c.funcs.push(ResolvedRef::new(Origin::Alias(1)));

    // Canon lower with opts.callback pointing at core-func[0].
    c.canon.push(Canon::Lower {
        func: FuncIdx(0),
        opts: CanonOpts {
            callback: Some(CoreFuncIdx(0)),
            async_: true,
            ..CanonOpts::default()
        },
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Canon(0))); // core-func[1] = trampoline

    // Inline core-instance exposing the trampoline for the probe.
    let lowered_name = c.strings.intern("perform-lowered");
    c.core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: lowered_name,
            target: SortIdx::CoreFunc(CoreFuncIdx(1)),
        }])));
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(1)));

    (c, provider)
}

/// Baseline component — same shape as the callback-enabled one but
/// with `opts.callback = None`. Used to prove the async widening
/// leaves the classic sync trampoline path untouched.
fn build_async_import_without_callback_component() -> (Component, String) {
    let mut c = Component::empty(0);

    let arg_name = c.strings.intern("n");
    let func_ty = TypeDef::Func(FuncType {
        params: Box::from([(arg_name, ValType::Prim(PrimValType::U32))]),
        result: Some(ValType::Prim(PrimValType::U32)),
        is_async: false,
    });
    c.types.push(func_ty);
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

    let perform_name = c.strings.intern("perform");
    let iface_ty = TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(TypeDef::Func(FuncType {
                params: Box::from([(arg_name, ValType::Prim(PrimValType::U32))]),
                result: Some(ValType::Prim(PrimValType::U32)),
                is_async: false,
            }))),
            InstanceTypeDecl::Export {
                name: perform_name,
                ty: ComponentTypeExtern::Func(TypeIdx(0)),
            },
        ]),
    });
    c.types.push(iface_ty);
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));

    let provider = "test:host/probe".to_string();
    c.imports.push(Import {
        name: ExternName {
            name: provider.clone().into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(1)),
    });
    c.instances_by_idx.push(ResolvedRef::new(Origin::Import(0)));

    c.aliases.push(Alias::InstanceExport {
        sort: SortTag::Func,
        instance: 0,
        name: perform_name,
    });
    c.funcs.push(ResolvedRef::new(Origin::Alias(0)));

    c.canon.push(Canon::Lower {
        func: FuncIdx(0),
        opts: CanonOpts::default(),
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Canon(0)));

    let lowered_name = c.strings.intern("perform-lowered");
    c.core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: lowered_name,
            target: SortIdx::CoreFunc(CoreFuncIdx(0)),
        }])));
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    (c, provider)
}
