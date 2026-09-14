//! Wall-3 gap-closure test — the M7 alias-space follow-through
//! for instance-typed outer exports.
//!
//! Wire shape: an outer component re-exports a nested-component
//! instance's own instance-typed export via `alias export instance`.
//! Pre-Wall-3 this tripped `resolve_instance_ordinal_to_nested_idx`
//! with the "only Definition (via ComponentInstance::Instantiate)
//! is wired at M7" diagnostic — the resolver refused every
//! `Origin::Alias(_)` shape on the component-instance index space.
//!
//! Post-fix the resolver walks the alias chain through the sibling's
//! own instance-typed exports (via
//! `resolve_instance_ordinal_to_nested_path`), and the
//! `InstanceExportBinding` records the projection so
//! `project_instance_export` composes it with the caller's inner
//! export name at call time.
//!
//! The full end-to-end proof against the composed
//! `inflect.adopt.wasm` fixture lives in `probe_inflect_adopt.rs` —
//! this synthetic scaffold hits the same resolver arm without
//! requiring the sibling cognition build.

use std::collections::BTreeMap;
use std::sync::Arc;

use wasmcm_adapter_mock::MockEngine;
use wasmcm_ir::instances::{Origin, ResolvedRef};
use wasmcm_ir::{
    Alias, Component, ComponentIdx, ComponentInstance, ComponentInstantiateArg, Export,
    ExternAttribute, ExternName, InstanceIdx, SortIdx, SortTag,
};
use wasmcm_runtime::{ImportedInstance, Runtime};

/// Outer re-exports a sibling-nested's `Instance`-typed export
/// through `alias export instance`. Post-Wall-3 the outer's exports
/// table binds the aliased slot; pre-Wall-3 the resolver refused it.
#[test]
fn wall_3_outer_reexport_of_nested_instance_export_via_alias() {
    let outer = build_outer_with_aliased_instance_reexport();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    let inst = rt
        .instantiate_with_imports(Arc::new(outer), imports)
        .expect(
            "Wall 3: an outer instance-typed export whose ordinal is Origin::Alias \
             projecting a sibling's own instance-typed export must bind cleanly",
        );
    let names: Vec<&str> = inst.export_names();
    assert!(
        names.contains(&"reexport-iface"),
        "expected 'reexport-iface' to bind via alias projection, got {names:?}"
    );
}

fn build_outer_with_aliased_instance_reexport() -> Component {
    // Leaf: an empty nested component — used twice (as the sub-instance
    // inside `nested`, and as the actual RuntimeInstance the outer's
    // alias projection ultimately resolves to).
    let leaf = Component::empty(0);

    // `nested`: instantiates one `leaf` and re-exports it under the
    // wire name `sub-iface` (an `Instance`-typed export). This is the
    // sibling whose export the outer's alias picks out.
    let mut nested = Component::empty(0);
    nested.components.push(Arc::new(leaf));
    nested
        .components_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));
    nested
        .component_instances
        .push(ComponentInstance::Instantiate {
            component: ComponentIdx(0),
            args: Box::from([] as [ComponentInstantiateArg; 0]),
        });
    nested
        .instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));
    nested.exports.push(Export {
        name: ExternName {
            name: "sub-iface".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        target: SortIdx::Instance(InstanceIdx(0)),
        ascribed: None,
    });

    // `outer`: instantiates `nested` and re-exports `nested`'s
    // `sub-iface` under `reexport-iface` via `alias export instance`.
    // Pre-Wall-3 the outer's instance-space slot #1 (Origin::Alias(0))
    // tripped `resolve_instance_ordinal_to_nested_idx`; post-fix the
    // path-aware resolver descends through the alias and records the
    // projection.
    let mut outer = Component::empty(0);
    outer.components.push(Arc::new(nested));
    outer
        .components_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    outer
        .component_instances
        .push(ComponentInstance::Instantiate {
            component: ComponentIdx(0),
            args: Box::from([] as [ComponentInstantiateArg; 0]),
        });
    outer
        .instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    let sub_iface_name = outer.strings.intern("sub-iface");
    outer.aliases.push(Alias::InstanceExport {
        sort: SortTag::Instance,
        instance: 0,
        name: sub_iface_name,
    });
    outer
        .instances_by_idx
        .push(ResolvedRef::new(Origin::Alias(0)));

    outer.exports.push(Export {
        name: ExternName {
            name: "reexport-iface".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        target: SortIdx::Instance(InstanceIdx(1)),
        ascribed: None,
    });

    outer
}
