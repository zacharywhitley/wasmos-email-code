//! Wall-10 gap-closure tests — three tightly-coupled sub-cases that
//! ADR-006's full-sandwich composition exercises in wasi-rs
//! (`WasmcmFullSandwichTest.sandwichSketch` on the Endive-adapter
//! side). Each sub-case reproduces the wire shape the wasi-rs
//! fixtures produce, in a hand-built synthetic component that does
//! not require the sibling `dist/` blob to be present. The full
//! end-to-end probe against the real `sandwich.component.wasm` lives
//! next to the `probe_wasi_p2_clocks.rs` probe under `#[ignore]`.
//!
//! - **Wall 10a** — `resolve_component_arg_source` handling of
//!   `SortIdx::Instance(_)` with `Origin::Import` (composition path
//!   where the outer's own instance-typed import is passed as a
//!   nested-component instantiate arg).
//! - **Wall 10b** — `resolve_interface_func_slot` walking the
//!   interface's local type space past *type-exports* (the `(export
//!   "instant" (type (eq 0)))` shape wit-bindgen emits for a wit
//!   `type instant = u64;` declaration) and `alias`-into-type-space
//!   entries (`use wasi:io/poll.{pollable}`), plus the trampoline's
//!   `Ref` chasing so the scalar-only bridge sees the underlying
//!   `Prim(_)` leaf.
//! - **Wall 10c** — `call_export` per-func projection through an
//!   [`ExportBindingKind::Instance`] binding when the caller invokes
//!   `iface.name.func` (or `iface.name#func`) on the outer instance.

use std::collections::BTreeMap;
use std::sync::Arc;

use wasmcm_adapter_mock::MockEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_ir::instances::{Origin, ResolvedRef};
use wasmcm_ir::{
    Alias, Canon, CanonOpts, Component, ComponentIdx, ComponentInstance,
    ComponentInstantiateArg, ComponentTypeExtern, CoreFuncIdx, CoreInlineExport, CoreInstance,
    Export, ExternAttribute, ExternName, ExternType, FuncIdx, FuncType, Import,
    InstanceIdx, InstanceTypeBody, InstanceTypeDecl, PrimValType, SortIdx, SortTag, TypeBound,
    TypeDef, TypeIdx, ValType,
};
use wasmcm_runtime::{HostCallbackDispatch, HostProviderId, ImportedInstance, Runtime};

// -----------------------------------------------------------------------------
// Wall 10a: Origin::Import on the outer instance space routes through the
// caller-supplied import map when passed as a nested-component
// instantiate arg.
// -----------------------------------------------------------------------------

/// Build an outer component that:
/// 1. Imports one interface (`wasip2:host/probe`).
/// 2. Defines one nested component that imports the *same* interface
///    by the same wire name, then canon-lowers its sole `probe` func.
/// 3. Instantiates the nested component, passing the outer's imported
///    instance (`Origin::Import`, instance-space ordinal 0) as the arg.
///
/// Pre-Wall-10a this failed at `instance-space ordinal #0 has origin
/// Import(0) — only Definition (via ComponentInstance::Instantiate) is
/// wired at M7`.
#[test]
fn wall_10a_outer_import_flows_through_to_nested_instantiate_arg() {
    let outer = build_outer_with_import_flowthrough();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let dispatch: HostCallbackDispatch =
        Arc::new(|_func_idx, _args: &[ComponentValue]| Ok(vec![ComponentValue::U64(0)]));
    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        "wasip2:host/probe".into(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(7),
            num_funcs: 1,
            dispatch,
        memory: None,
        },
    );
    let inst = rt
        .instantiate_with_imports(Arc::new(outer), imports)
        .expect(
            "Wall 10a: outer-instance-space Origin::Import must route through the \
             caller's import map when passed as a nested-instantiate arg",
        );
    assert_eq!(
        inst.satisfied_import_provider_id("wasip2:host/probe"),
        Some(HostProviderId(7)),
        "the flow-through must preserve the caller's provider id",
    );
}

#[allow(clippy::too_many_lines)]
fn build_outer_with_import_flowthrough() -> Component {
    // Interface type: `probe: () -> u64`.
    let mut outer = Component::empty(0);
    let probe_name = outer.strings.intern("probe");
    let ret_ty = TypeDef::Func(FuncType {
        params: Box::from([] as [(wasmcm_ir::StringId, ValType); 0]),
        result: Some(ValType::Prim(PrimValType::U64)),
        is_async: false,
    });
    let iface_ty = TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(ret_ty)),
            InstanceTypeDecl::Export {
                name: probe_name,
                ty: ComponentTypeExtern::Func(TypeIdx(0)),
            },
        ]),
    });
    outer.types.push(iface_ty);
    outer
        .types_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    outer.imports.push(Import {
        name: ExternName {
            name: "wasip2:host/probe".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(0)),
    });
    outer
        .instances_by_idx
        .push(ResolvedRef::new(Origin::Import(0)));

    // Nested component: same wire name, uses the passed instance as
    // its own interface import, then canon-lowers `probe` to prove
    // the callback path is intact.
    let mut nested = Component::empty(0);
    let nested_probe = nested.strings.intern("probe");
    let nested_ret = TypeDef::Func(FuncType {
        params: Box::from([] as [(wasmcm_ir::StringId, ValType); 0]),
        result: Some(ValType::Prim(PrimValType::U64)),
        is_async: false,
    });
    let nested_iface = TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(nested_ret)),
            InstanceTypeDecl::Export {
                name: nested_probe,
                ty: ComponentTypeExtern::Func(TypeIdx(0)),
            },
        ]),
    });
    nested.types.push(nested_iface);
    nested
        .types_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));
    nested.imports.push(Import {
        name: ExternName {
            name: "wasip2:host/probe".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(0)),
    });
    nested
        .instances_by_idx
        .push(ResolvedRef::new(Origin::Import(0)));
    nested.aliases.push(Alias::InstanceExport {
        sort: SortTag::Func,
        instance: 0,
        name: nested_probe,
    });
    nested.funcs.push(ResolvedRef::new(Origin::Alias(0)));
    nested.canon.push(Canon::Lower {
        func: FuncIdx(0),
        opts: CanonOpts::default(),
    });
    nested.core_funcs.push(ResolvedRef::new(Origin::Canon(0)));
    let rename = nested.strings.intern("proxied-probe");
    nested
        .core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: rename,
            target: SortIdx::CoreFunc(CoreFuncIdx(0)),
        }])));
    nested
        .core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    outer.components.push(Arc::new(nested));
    outer
        .components_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    // Instantiate the nested component with the outer's import as arg.
    outer
        .component_instances
        .push(ComponentInstance::Instantiate {
            component: ComponentIdx(0),
            args: Box::from([ComponentInstantiateArg {
                name: ExternName {
                    name: "wasip2:host/probe".into(),
                    attrs: Box::from([] as [ExternAttribute; 0]),
                },
                target: SortIdx::Instance(InstanceIdx(0)),
            }]),
        });
    outer
        .instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    outer
}

// -----------------------------------------------------------------------------
// Wall 10b: interface with `type X = u64;` (a type-export via
// `(type (eq 0))`) + a func returning that type synthesises cleanly.
// -----------------------------------------------------------------------------

/// The pre-Wall-10b failure was: canon-lower target func 'now' in
/// interface `TypeIdx(0)`: local type-idx `TypeIdx(2)` out of range
/// (interface has 2 local types). The fix walks *every* decl that
/// grows the local type space in wire order (Type / Alias-into-Type /
/// Export-of-Type) so the func's type-idx lookup stays wire-aligned,
/// and the trampoline's `Ref` chase inlines the local body up to a
/// `Prim(_)` leaf so the scalar-only bridge accepts it.
#[test]
fn wall_10b_interface_with_type_export_and_typed_result_instantiates() {
    let component = build_component_with_type_export_interface();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let dispatch: HostCallbackDispatch =
        Arc::new(|_func_idx, _args: &[ComponentValue]| Ok(vec![ComponentValue::U64(42)]));
    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        "wasi:clocks/monotonic-clock@0.2.3".into(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(11),
            num_funcs: 1,
            dispatch,
        memory: None,
        },
    );
    let inst = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect(
            "Wall 10b: interface with a type-export (`type instant = u64;`) plus \
             a func returning that type must synthesise the canon-lower target \
             through the scalar-only bridge",
        );
    assert_eq!(
        inst.satisfied_import_provider_id("wasi:clocks/monotonic-clock@0.2.3"),
        Some(HostProviderId(11)),
    );
}

fn build_component_with_type_export_interface() -> Component {
    // Interface with the same wire shape wit-bindgen emits for
    // wasi:clocks/monotonic-clock@0.2.3's `now` (minus the noise):
    //
    //   type instant = u64;                       ;; local type 0
    //   type _instant_export = (type (eq 0));     ;; local type 1
    //   type now_ty = func() -> local[1];         ;; local type 2
    //   now: func() -> instant                    ;; funcs[?]
    //
    // The pre-Wall-10b code only saw the two Type decls and missed
    // the type-export slot, so `func (type 2)` was out-of-range.
    let mut c = Component::empty(0);
    let instant_name = c.strings.intern("instant");
    let now_name = c.strings.intern("now");

    let type0 = TypeDef::Defined(wasmcm_ir::DefValType::Prim(PrimValType::U64));
    let type2 = TypeDef::Func(FuncType {
        params: Box::from([] as [(wasmcm_ir::StringId, ValType); 0]),
        // Reference the interface-local type-idx that the type-export
        // introduced. Pre-Wall-10b, this Ref went unresolved.
        result: Some(ValType::Ref(TypeIdx(1))),
        is_async: false,
    });
    let iface_ty = TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(type0)),
            InstanceTypeDecl::Export {
                name: instant_name,
                ty: ComponentTypeExtern::Type(TypeBound::Eq(TypeIdx(0))),
            },
            InstanceTypeDecl::Type(Box::new(type2)),
            InstanceTypeDecl::Export {
                name: now_name,
                ty: ComponentTypeExtern::Func(TypeIdx(2)),
            },
        ]),
    });
    c.types.push(iface_ty);
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    c.imports.push(Import {
        name: ExternName {
            name: "wasi:clocks/monotonic-clock@0.2.3".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(0)),
    });
    c.instances_by_idx
        .push(ResolvedRef::new(Origin::Import(0)));
    c.aliases.push(Alias::InstanceExport {
        sort: SortTag::Func,
        instance: 0,
        name: now_name,
    });
    c.funcs.push(ResolvedRef::new(Origin::Alias(0)));
    c.canon.push(Canon::Lower {
        func: FuncIdx(0),
        opts: CanonOpts::default(),
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Canon(0)));
    let rename = c.strings.intern("now-lowered");
    c.core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: rename,
            target: SortIdx::CoreFunc(CoreFuncIdx(0)),
        }])));
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));
    c
}

// -----------------------------------------------------------------------------
// Wall 10c: call_export's per-func projection through an
// `ExportBindingKind::Instance` binding.
// -----------------------------------------------------------------------------

/// Build a two-component composition:
///
/// - `provider` — imports one interface and canon-lowers its sole
///   `ping` func, then canon-lifts a matching wrapper it also exports
///   under `ping`. Two nested-component instances of the same provider
///   are materialised so both `.`- and `#`-separated projections can
///   be exercised in a single test.
///
/// The outer's exports include *instance-typed* re-exports of the
/// nested provider instances under two distinct wire names, and the
/// per-func projection under `iface.ping` / `iface#ping` must dispatch
/// through the projected nested instance.
///
/// This test does NOT exercise a real canon-lift dispatch — the
/// underlying binding is bound but the dispatch pathway needs a real
/// core engine (the MockEngine's `call` traps on any host-callback
/// path). What we assert on is the projection lookup itself: a call
/// with the exact export name returns `MissingExport`, whereas
/// `project_instance_export`-driven dispatch fails one layer deeper
/// (the nested's own `MissingExport("ping")` since the shim re-export
/// binding is a separate wall). Both outcomes prove the projection
/// logic reached the nested instance rather than short-circuiting at
/// the outer.
#[test]
fn wall_10c_call_export_projects_through_instance_typed_binding() {
    use wasmcm_runtime::RuntimeError;
    let component = build_provider_with_instance_exports();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let inst = rt
        .instantiate(Arc::new(component))
        .expect("provider with instance-typed exports must instantiate");
    // Verify the instance-typed exports are present under both wire
    // names.
    let names: std::collections::HashSet<_> = inst.export_names().into_iter().collect();
    assert!(names.contains("wasip2:host/probe@0.1.0"));
    assert!(names.contains("wasip2:host/probe2@0.1.0"));

    // Unprojected exact-name call — non-callable instance binding.
    let mut engine2 = wasmcm_adapter_mock::MockEngine::new();
    let mut inst = inst;
    let err = inst
        .call_export(&mut engine2, "wasip2:host/probe@0.1.0", &[])
        .expect_err("instance-typed export has no callable form on its own");
    match err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("instance-typed"),
                "expected instance-typed diagnostic, got: {msg}"
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }

    // Projected call: dot separator. The nested instance does not
    // itself bind a `ping` export (that binding needs the Wall 11
    // Origin::Import re-export wire), so the projection reaches the
    // nested's `MissingExport("ping")` — which proves the outer
    // dispatched through the projection instead of failing at the
    // outer layer.
    let err = inst
        .call_export(&mut engine2, "wasip2:host/probe@0.1.0.ping", &[])
        .expect_err("projection reaches nested, but nested has no ping export bound");
    match err {
        RuntimeError::MissingExport(name) => {
            assert_eq!(
                name, "ping",
                "the projection must dispatch on the trailing `ping` piece, \
                 not on the composite name"
            );
        }
        other => panic!("expected MissingExport(\"ping\") from projected call, got {other:?}"),
    }

    // Projected call: `#` separator, same expectation.
    let err = inst
        .call_export(&mut engine2, "wasip2:host/probe2@0.1.0#ping", &[])
        .expect_err("`#` projection reaches nested, no ping export bound");
    match err {
        RuntimeError::MissingExport(name) => {
            assert_eq!(name, "ping");
        }
        other => panic!("expected MissingExport(\"ping\") from `#` projected call, got {other:?}"),
    }
}

fn build_provider_with_instance_exports() -> Component {
    // Outer: two nested-component instances of the same trivial
    // "empty exports" nested component, re-exported by name so the
    // outer's export table carries two `ExportBindingKind::Instance`
    // rows.
    let mut outer = Component::empty(0);

    // The nested component is intentionally empty (no imports, no
    // exports) — the projection logic only needs an
    // `ExportBindingKind::Instance` binding whose `nested_idx`
    // resolves to a real RuntimeInstance; whether the inner has a
    // `ping` binding is orthogonal (and covered by the "no ping
    // export bound" arm of the assertion).
    let nested = Component::empty(0);
    outer.components.push(Arc::new(nested));
    outer
        .components_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    // component-instance-space[0]: instantiate nested component with
    // no args.
    outer
        .component_instances
        .push(ComponentInstance::Instantiate {
            component: ComponentIdx(0),
            args: Box::from([] as [ComponentInstantiateArg; 0]),
        });
    outer
        .instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    // component-instance-space[1]: same nested, second instance so
    // the two exports project distinct nested_idx values.
    outer
        .component_instances
        .push(ComponentInstance::Instantiate {
            component: ComponentIdx(0),
            args: Box::from([] as [ComponentInstantiateArg; 0]),
        });
    outer
        .instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(1)));

    // Re-export both under wire names.
    outer.exports.push(Export {
        name: ExternName {
            name: "wasip2:host/probe@0.1.0".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        target: SortIdx::Instance(InstanceIdx(0)),
        ascribed: None,
    });
    outer.exports.push(Export {
        name: ExternName {
            name: "wasip2:host/probe2@0.1.0".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        target: SortIdx::Instance(InstanceIdx(1)),
        ascribed: None,
    });

    outer
}
