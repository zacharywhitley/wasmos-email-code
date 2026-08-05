//! Reentrancy-invariant tests — ADR-014 Phase 7 audit + ADR-015
//! enforcement.
//!
//! Every test in this file targets one of the enforcement gaps
//! catalogued in [`docs/reentrancy-audit.md`](../../../docs/reentrancy-audit.md)
//! and promoted to a normative invariant by
//! [`docs/decisions/ADR-015-reentrancy-invariants.md`](../../../docs/decisions/ADR-015-reentrancy-invariants.md).
//!
//! # Cross-reference
//!
//! - Audit: `docs/reentrancy-audit.md`
//! - Mandate: `docs/decisions/ADR-014-provider-architecture.md`
//!   §Reentrancy note, §Implementation plan Phase 7.
//! - Landing plan: `docs/decisions/ADR-015-reentrancy-invariants.md`
//!
//! # Test surface
//!
//! - **Gap A (`reentry_into_same_instance_from_host_callback_is_rejected`)**:
//!   the runtime-scoped MAY_ENTER guard rejects a second entry into
//!   the same [`wasmcm_runtime::RuntimeInstance`] with
//!   [`wasmcm_runtime::RuntimeError::ReentryIntoInstance`]
//!   `{ kind: SameInstance }`.
//! - **Gap C (`nested_delegate_reentry_into_outer_is_rejected`)**:
//!   the same guard, driven with two instances, distinguishes
//!   the M7-era cross-instance shape and reports
//!   `{ kind: CrossInstanceNesting }`.
//! - **Gap D (`self_hosted_with_state_double_borrow_is_rejected`)**:
//!   the wasm-self `with_state` singleton now uses `RefCell` and
//!   panics on a re-entrant borrow rather than aliasing the
//!   `UnsafeCell` interior.
//! - **Gap E (`async_callback_binding_refuses_on_non_caller_mediated_engine`)**:
//!   `mint_host_callback_handle_async` refuses to synthesise a
//!   trampoline against an engine advertising
//!   `caller_mediated_call = false` and returns
//!   [`wasmcm_runtime::RuntimeError::CallerMediatedCallRequired`].
//! - **Gap F (`post_return_debt_names_instance_owner_in_diagnostic`)**:
//!   the diagnostic-only Phase-7 fix — kept as the wording pin.

use std::collections::BTreeMap;
use std::sync::Arc;

use wasmcm_adapter_mock::MockEngine;
use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_host_api::engine::HostEngine;
use wasmcm_ir::instances::{Origin, ResolvedRef};
use wasmcm_ir::{
    Alias, Canon, CanonOpts, Component, ComponentTypeExtern, CoreFuncIdx, CoreInlineExport,
    CoreInstance, CoreModule, ExternAttribute, ExternName, ExternType, FuncIdx, FuncType, Import,
    InstanceTypeBody, InstanceTypeDecl, PrimValType, SortIdx, SortTag, TypeDef, TypeIdx, ValType,
};
use wasmcm_runtime::{
    HostCallbackDispatch, HostProviderId, ImportedInstance, PreemptClass, ReentrancyKind, Runtime,
    RuntimeError,
};

/// Helper — resolve a bundled fixture directory the same way the
/// M5 post-return tests do. Kept local so future tests here don't
/// have to duplicate the pathing walk.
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

// -----------------------------------------------------------------------------
// Gap A — MAY_ENTER guard on `RuntimeInstance`. See audit §6 Gap A,
// ADR-015 INV-1.
// -----------------------------------------------------------------------------

/// A synchronous re-entry into the SAME `RuntimeInstance` while its
/// original `call_export` is still on the stack MUST fail with
/// [`RuntimeError::ReentryIntoInstance`] `{ kind: SameInstance }`,
/// regardless of backend permissiveness.
///
/// The classic form of this bug fires from inside a
/// `HostCallbackDispatch` closure: the closure body reaches back into
/// the `Runtime::call_export` API on the same instance. We simulate
/// that shape here by holding the runtime-scoped MAY_ENTER entry
/// ticket ahead of a plain `call_export` call — the guard sees the
/// owner already active and rejects the fresh entry.
///
/// Today (pre-ADR-015) this would silently succeed on the mock adapter
/// (§4.3 permissive) and panic with a `BorrowMutError` on wasmtime-
/// core. ADR-015 unifies the observable behaviour across backends.
#[test]
fn reentry_into_same_instance_from_host_callback_is_rejected() {
    let bytes =
        std::fs::read(fixture_path("04-string-out")).expect("read 04-string-out fixture");
    let component = wasmcm_parser::parse(&bytes).expect("parse component");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt.instantiate(Arc::new(component)).expect("instantiate");
    let owner = inst.owner();

    // Simulate "an outer call_export is still on the stack" by holding
    // an entry ticket. Any subsequent `call_export` on this instance
    // must trip the MAY_ENTER guard with SameInstance.
    let _outer_ticket = rt
        .__reentrancy_test_enter(owner, PreemptClass::Normal)
        .expect("outer entry acquires ticket");
    let err = inst
        .call_export(rt.engine_mut(), "hello", &[])
        .expect_err("re-entry while outer is active must fail");
    match err {
        RuntimeError::ReentryIntoInstance { instance, kind, from } => {
            assert_eq!(instance, owner, "same-instance re-entry names the instance");
            assert_eq!(kind, ReentrancyKind::SameInstance);
            assert!(
                from == "call_export" || from == "call_export_no_auto_post_return",
                "diagnostic pinpoints the entry point (got {from})",
            );
        }
        other => panic!("expected ReentryIntoInstance {{ SameInstance }}, got {other:?}"),
    }
}

// -----------------------------------------------------------------------------
// Gap C — cross-instance MAY_ENTER on the M7 delegate shape. See audit
// §6 Gap C, ADR-015 INV-1.
// -----------------------------------------------------------------------------

/// Two RuntimeInstances share the same runtime-scoped guard. Entering
/// nested Y while outer X is still on the stack is LEGAL (§3 row 12).
/// A callback body captured against X trying to re-enter X from inside
/// Y's active frame MUST fail with
/// [`ReentrancyKind::CrossInstanceNesting`] — the shape that
/// distinguishes M7 composition abuse from the trivial same-instance
/// case (Gap A).
#[test]
fn nested_delegate_reentry_into_outer_is_rejected() {
    let bytes =
        std::fs::read(fixture_path("04-string-out")).expect("read 04-string-out fixture");
    // Parse the bytes twice — `wasmcm_ir::Component` is not `Clone`
    // and the runtime consumes each component behind an `Arc`.
    let outer_component = wasmcm_parser::parse(&bytes).expect("parse outer component");
    let nested_component = wasmcm_parser::parse(&bytes).expect("parse nested component");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);

    // Two instances of the same component — different owners, same
    // guard because they share `rt`.
    let mut outer = rt
        .instantiate(Arc::new(outer_component))
        .expect("instantiate outer");
    let nested = rt
        .instantiate(Arc::new(nested_component))
        .expect("instantiate nested");
    let outer_owner = outer.owner();
    let nested_owner = nested.owner();
    assert_ne!(outer_owner, nested_owner);

    // Simulate outer still on the stack + nested currently active
    // (its `call_export` in flight).  Tickets stack in acquisition
    // order and release in reverse.
    let _outer_ticket = rt
        .__reentrancy_test_enter(outer_owner, PreemptClass::Normal)
        .expect("outer entry acquires ticket");
    let _nested_ticket = rt
        .__reentrancy_test_enter(nested_owner, PreemptClass::Normal)
        .expect("nested entry from inside outer is LEGAL — fresh owner");

    // A callback body captured against `outer` tries to re-enter it
    // while nested is executing.
    let err = outer
        .call_export(rt.engine_mut(), "hello", &[])
        .expect_err("cross-instance nested re-entry into outer must fail");
    match err {
        RuntimeError::ReentryIntoInstance { instance, kind, .. } => {
            assert_eq!(instance, outer_owner);
            assert_eq!(
                kind,
                ReentrancyKind::CrossInstanceNesting,
                "the M7 composition arm must classify as CrossInstanceNesting",
            );
        }
        other => panic!(
            "expected ReentryIntoInstance {{ CrossInstanceNesting }}, got {other:?}"
        ),
    }
    // Keep the nested instance alive until end-of-scope so its ticket
    // scope matches the assertion above.
    let _ = nested.export_names();
}

// -----------------------------------------------------------------------------
// D-009 (elena-wasm) — pre-empt call class bypasses the guard for
// `cancel-*` prefixed exports so a `cancel-command` reentry can reach
// the still-executing outer `command()`'s instance. See
// `elena-wasm/docs/decisions.md#d-009`.
// -----------------------------------------------------------------------------

/// While an outer `command()` is on the stack (simulated by holding a
/// Normal entry ticket), a `cancel-*` prefixed call MUST bypass the
/// guard and reach dispatch. The 04-string-out fixture has no
/// `cancel-*` export, so dispatch surfaces
/// [`RuntimeError::MissingExport`] rather than the pre-guard
/// [`RuntimeError::ReentryIntoInstance`] — that distinction is
/// exactly what pins the bypass.
#[test]
fn preempt_call_bypasses_same_instance_guard() {
    let bytes =
        std::fs::read(fixture_path("04-string-out")).expect("read 04-string-out fixture");
    let component = wasmcm_parser::parse(&bytes).expect("parse component");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt.instantiate(Arc::new(component)).expect("instantiate");
    let owner = inst.owner();

    // Outer command still on the stack.
    let _outer_ticket = rt
        .__reentrancy_test_enter(owner, PreemptClass::Normal)
        .expect("outer command acquires ticket");

    // A `cancel-*` prefixed call MUST bypass the guard. There is no
    // such export on the fixture, so we see MissingExport — proving
    // dispatch was reached (rather than being aborted at the guard).
    let err = inst
        .call_export(rt.engine_mut(), "cancel-command", &[])
        .expect_err("no such export, but the call must reach dispatch");
    match err {
        RuntimeError::MissingExport(name) => {
            assert_eq!(name, "cancel-command");
        }
        RuntimeError::ReentryIntoInstance { kind, .. } => {
            panic!(
                "preempt call MUST bypass the guard — got ReentryIntoInstance {{ {kind:?} }}"
            )
        }
        other => panic!("expected MissingExport (guard was bypassed), got {other:?}"),
    }

    // The bypass is visible on the audit counter.
    assert_eq!(
        inst.preempt_bypass_count(),
        1,
        "the preempt call MUST be recorded on the audit counter"
    );
}

/// After a preempt call returns, the guard's active set MUST NOT
/// carry a lingering entry — the outer ticket still owns its slot,
/// and the preempt ticket's Drop is a no-op. Verified by observing
/// that a subsequent Normal re-entry into the same owner still trips
/// the classic Gap-A rejection (which requires the outer's entry to
/// still be present but the preempt's phantom entry to be absent).
#[test]
fn preempt_call_still_records_entry() {
    let bytes =
        std::fs::read(fixture_path("04-string-out")).expect("read 04-string-out fixture");
    let component = wasmcm_parser::parse(&bytes).expect("parse component");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt.instantiate(Arc::new(component)).expect("instantiate");
    let owner = inst.owner();

    let _outer_ticket = rt
        .__reentrancy_test_enter(owner, PreemptClass::Normal)
        .expect("outer command acquires ticket");

    // Drive the preempt call and let its RAII ticket drop at the
    // scope exit. The bypass counter bumps; MissingExport (no
    // fixture-side cancel-* export) is the expected dispatch error.
    let _ = inst.call_export(rt.engine_mut(), "cancel-command", &[]);
    assert_eq!(inst.preempt_bypass_count(), 1);

    // Outer's entry MUST still be live — a Normal re-entry into the
    // same owner still trips Gap-A. If the preempt ticket had
    // stripped the outer's slot on drop, the following would
    // succeed and reach MissingExport instead.
    let err = inst
        .call_export(rt.engine_mut(), "hello", &[])
        .expect_err("Gap-A rejection still fires — outer's entry is intact");
    match err {
        RuntimeError::ReentryIntoInstance { kind, .. } => {
            assert_eq!(
                kind,
                ReentrancyKind::SameInstance,
                "the preempt drop MUST NOT leak the outer's active slot"
            );
        }
        other => panic!("expected ReentryIntoInstance {{ SameInstance }}, got {other:?}"),
    }
}

/// Regression guard: a non-preempt (`Normal`) re-entry MUST still
/// trip the classic Gap-A / Gap-C rejection. This pins that the
/// D-009 landing did not accidentally loosen the guard for every
/// call — only for the `cancel-*` classification.
#[test]
fn normal_call_still_rejects_reentry() {
    let bytes =
        std::fs::read(fixture_path("04-string-out")).expect("read 04-string-out fixture");
    let component = wasmcm_parser::parse(&bytes).expect("parse component");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt.instantiate(Arc::new(component)).expect("instantiate");
    let owner = inst.owner();

    let _outer_ticket = rt
        .__reentrancy_test_enter(owner, PreemptClass::Normal)
        .expect("outer entry acquires ticket");

    // `hello` is a normal export (no `cancel-` prefix) so its call
    // MUST still be rejected by the guard.
    let err = inst
        .call_export(rt.engine_mut(), "hello", &[])
        .expect_err("normal re-entry MUST still fail");
    match err {
        RuntimeError::ReentryIntoInstance {
            instance,
            kind,
            from,
        } => {
            assert_eq!(instance, owner);
            assert_eq!(kind, ReentrancyKind::SameInstance);
            assert_eq!(from, "call_export");
        }
        other => panic!("expected ReentryIntoInstance, got {other:?}"),
    }

    // And no bypass was recorded — Normal calls never touch the
    // audit counter.
    assert_eq!(inst.preempt_bypass_count(), 0);
}

/// D-009's "verifiable at boot" clause: the `preempt_export_names()`
/// accessor enumerates the preempt surface from the guest's declared
/// exports at boot, using strict byte-exact prefix matching. A
/// mis-named guest method (missing hyphen, wrong case, prefix-in-
/// middle) does NOT get preempt semantics — it stays a normal export
/// and would trip the guard on re-entry rather than silently
/// bypassing it.
///
/// The 04-string-out fixture has no `cancel-*` export so the list is
/// empty; the classifier is exercised directly with the mis-named
/// variants to pin the strict-prefix contract at the API boundary.
#[test]
fn preempt_prefix_is_verified_at_boot() {
    let bytes =
        std::fs::read(fixture_path("04-string-out")).expect("read 04-string-out fixture");
    let component = wasmcm_parser::parse(&bytes).expect("parse component");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let inst = rt.instantiate(Arc::new(component)).expect("instantiate");

    // The fixture has one non-cancel export.
    let all_exports = inst.export_names();
    assert!(
        all_exports.iter().any(|n| *n == "hello"),
        "04-string-out fixture exports `hello`",
    );
    // None of the fixture's exports match the preempt prefix.
    let preempt = inst.preempt_export_names();
    assert!(
        preempt.is_empty(),
        "04-string-out fixture has no `cancel-*` exports; got {preempt:?}",
    );

    // Mis-named preempt candidates MUST NOT classify as Preempt.
    // If they did, a guest developer who typo'd the export name
    // would silently get preempt semantics — precisely what D-009
    // rules out with the byte-exact prefix.
    for mis_named in [
        "cancelcommand",  // missing hyphen
        "Cancel-command", // wrong case
        "foo-cancel-x",   // prefix, not substring
        "cancel",         // bare word — no `-` suffix
    ] {
        assert_eq!(
            PreemptClass::for_export_name(mis_named),
            PreemptClass::Normal,
            "mis-named preempt candidate `{mis_named}` MUST NOT get preempt semantics"
        );
    }

    // The real prefix is honoured.
    assert_eq!(
        PreemptClass::for_export_name("cancel-command"),
        PreemptClass::Preempt,
    );
}

// -----------------------------------------------------------------------------
// Gap E — async-callback synthesis gates on caller_mediated_call. See
// audit §6 Gap E, ADR-015 INV-3.
// -----------------------------------------------------------------------------

/// `mint_host_callback_handle_async` fires the resolved `opts.callback`
/// via `engine.call` from inside the outer trampoline body — a sync
/// re-entry the spec sanctions ONLY when the backend exposes a
/// per-invocation caller-mediated surface.
///
/// The mock adapter (§4.3) is physically permissive but has no
/// caller-mediated wire, so its default
/// `EngineCapabilities.caller_mediated_call` is `false`. Synthesis
/// MUST refuse at bind time with
/// [`RuntimeError::CallerMediatedCallRequired`] naming the offending
/// operation.
///
/// Pre-ADR-015 the mock silently accepted the binding and would trap
/// only if the callback fired.
#[test]
fn async_callback_binding_refuses_on_non_caller_mediated_engine() {
    // Cross-check the mock's default: `caller_mediated_call = false`.
    let default_caps = MockEngine::new().engine_capabilities();
    assert!(
        !default_caps.caller_mediated_call,
        "mock's default caller_mediated_call must be false — the ADR-015 \
         gate depends on it",
    );

    // Build a component whose canon lower declares opts.callback and
    // instantiate it against a mock engine + HostCallback dispatcher.
    // The instantiate call must fail on the async trampoline synthesis.
    let (component, provider) = build_async_import_with_callback_component();
    let engine = MockEngine::new();
    register_dummy_callback_module(&engine);
    let mut rt = Runtime::new(engine);

    let dispatch: HostCallbackDispatch =
        Arc::new(|_func_idx, _args| Ok(vec![ComponentValue::U32(0)]));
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
    let err = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect_err(
            "async-callback binding must refuse on an engine that reports \
             caller_mediated_call = false",
        );
    match err {
        RuntimeError::CallerMediatedCallRequired { operation } => {
            assert_eq!(operation, "mint_host_callback_handle_async");
        }
        other => panic!("expected CallerMediatedCallRequired, got {other:?}"),
    }
}

// -----------------------------------------------------------------------------
// Gap D — self-hosted `with_state` alias detection. See audit §6 Gap D,
// ADR-015 INV-5.
// -----------------------------------------------------------------------------

/// The runtime-guest's `with_state` singleton previously wrapped its
/// interior in an `UnsafeCell` and relied on a doc-comment
/// "no re-entrancy" convention.  Under ADR-015 the interior is now a
/// `RefCell` and a re-entrant call traps deterministically.
///
/// This test drives the guard directly via the runtime-guest crate's
/// public `with_state` entry point — running on the native (non-wasm32)
/// target so the panic surfaces cleanly. On the wasm32 build the same
/// panic lowers to `unreachable`.
///
/// The `#[should_panic]` marker + substring match pins the exact
/// diagnostic string introduced by the Gap-D fix — any future refactor
/// that drops the `try_borrow_mut` guard silently flips this.
#[test]
#[cfg_attr(target_arch = "wasm32", ignore = "with_state panics lower to unreachable on wasm32")]
#[should_panic(expected = "re-entrant call into with_state detected")]
fn self_hosted_with_state_double_borrow_is_rejected() {
    // Outer with_state borrow — its closure body attempts a fresh
    // re-entrant with_state call. The RefCell inside GlobalState sees
    // the outer borrow is live and traps via the panic ADR-015 §D-1
    // INV-5 mandates.
    wasmcm_runtime_guest::runtime_state::with_state(|_outer_state| {
        wasmcm_runtime_guest::runtime_state::with_state(|_inner| {
            panic!("inner with_state was reached — the guard should have tripped first");
        });
    });
}

// -----------------------------------------------------------------------------
// Gap F — the diagnostic-only fix that landed inline in Phase 7. Kept
// green because the wording is normative: composed-instance scenarios
// (M7 delegation) MUST see the InstanceOwner id in the error text.
// -----------------------------------------------------------------------------

/// The `PostReturnDebtViolation` diagnostic must name the debt-owning
/// `InstanceOwner` so composed-instance scenarios (M7 delegation) stay
/// debuggable from the error text alone. Landed as an inline Phase-7
/// fix; ADR-015 formalises the classification.
#[test]
fn post_return_debt_names_instance_owner_in_diagnostic() {
    let bytes = std::fs::read(fixture_path("04-string-out"))
        .expect("read 04-string-out — build fixtures before running this test");
    let component = wasmcm_parser::parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(Arc::new(component))
        .expect("instantiate 04-string-out");

    let results = inst
        .call_export_no_auto_post_return(rt.engine_mut(), "hello", &[])
        .expect("call_export_no_auto_post_return");
    assert_eq!(results.len(), 1);
    assert!(matches!(&results[0], ComponentValue::Str(_)));
    assert!(
        inst.pending_post_return().is_some(),
        "manual-mode call must leave debt for the 04-string-out lift"
    );

    // Attempt a second call while debt is outstanding — the error text
    // MUST include the "instance #<owner_id>" tag introduced by the
    // Phase-7 Gap-F inline fix.
    let err = inst
        .call_export(rt.engine_mut(), "hello", &[])
        .expect_err("second call while debt outstanding must fail");
    match err {
        RuntimeError::PostReturnDebtViolation(msg) => {
            assert!(
                msg.contains("instance #"),
                "diagnostic must name the debt-owning InstanceOwner: {msg}"
            );
        }
        other => panic!("expected PostReturnDebtViolation, got {other:?}"),
    }

    // The wrong-name discharge path must also carry the owner tag.
    let err = inst
        .consume_result_and_post_return(rt.engine_mut(), "not-hello")
        .expect_err("wrong-name discharge must fail");
    match err {
        RuntimeError::PostReturnDebtViolation(msg) => {
            assert!(
                msg.contains("instance #"),
                "wrong-name diagnostic must name the InstanceOwner: {msg}"
            );
        }
        other => panic!("expected PostReturnDebtViolation, got {other:?}"),
    }

    // Clean up so the fixture's post-return actually runs — a manual-
    // mode test that leaves debt outstanding would panic in the drop
    // path once ADR-015's enforcement lands.
    inst.consume_result_and_post_return(rt.engine_mut(), "hello")
        .expect("discharge the outstanding debt");

    // And a discharge-with-no-debt error carries the tag too.
    let err = inst
        .consume_result_and_post_return(rt.engine_mut(), "hello")
        .expect_err("second discharge with no debt must fail");
    match err {
        RuntimeError::PostReturnDebtViolation(msg) => {
            assert!(
                msg.contains("instance #"),
                "no-debt diagnostic must name the InstanceOwner: {msg}"
            );
        }
        other => panic!("expected PostReturnDebtViolation, got {other:?}"),
    }
}

// -----------------------------------------------------------------------------
// Component builders — reused by the Gap-E test above.
// The shape mirrors `crates/wasmcm-runtime/tests/m12e_beta3_auto_callback.rs`;
// duplicated here (rather than sharing a helper) so this file compiles
// and runs standalone even if that test moves.
// -----------------------------------------------------------------------------

const CALLBACK_MODULE_BYTES: &[u8] = b"ADR015_GAP_E_CALLBACK_MODULE";

/// Register a mock module exposing a single `[i32, i32, i32] -> [i32]`
/// export named `on-complete` — the async-callback trampoline aliases
/// into it via `opts.callback = Some(CoreFuncIdx(0))`.
///
/// Kept minimal because the Gap-E test never reaches the callback body:
/// synthesis refuses first.
fn register_dummy_callback_module(engine: &MockEngine) {
    use std::sync::Arc as StdArc;
    use wasmcm_adapter_mock::module::{
        ExportDecl, ExportSpec, MockFnBody, MockFunc, ModuleDescriptor,
    };
    use wasmcm_host_api::value::{FuncType as CoreFuncType, ValType as CoreValType};
    use wasmcm_host_api::Value;

    let ty = CoreFuncType {
        params: vec![CoreValType::I32, CoreValType::I32, CoreValType::I32],
        results: vec![CoreValType::I32],
    };
    let body: MockFnBody = StdArc::new(|_ctx, _args| Ok(vec![Value::I32(0)]));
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

/// Build a component whose canon lower declares `opts.callback = Some(F)`
/// where `F` aliases into a real core-instance export.
///
/// Mirrors the `m12e_beta3_auto_callback::build_async_import_with_callback_component`
/// helper — kept local so this file is self-contained.
fn build_async_import_with_callback_component() -> (Component, String) {
    let mut c = Component::empty(0);

    let arg_name = c.strings.intern("n");
    let func_ty = TypeDef::Func(FuncType {
        params: Box::from([(arg_name, ValType::Prim(PrimValType::U32))]),
        result: Some(ValType::Prim(PrimValType::U32)),
        is_async: true,
    });
    c.types.push(func_ty);
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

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
    c.core_funcs.push(ResolvedRef::new(Origin::Alias(0)));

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

    c.canon.push(Canon::Lower {
        func: FuncIdx(0),
        opts: CanonOpts {
            callback: Some(CoreFuncIdx(0)),
            async_: true,
            ..CanonOpts::default()
        },
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Canon(0)));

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
