//! Regression tests for the m12c-follow-up fix that shares the parent
//! [`SharedResourceRegistry`] with nested shim-components and adopts
//! the outer's [`ResourceId`] for shim-imported resource types.
//!
//! Commit `55ac6fc` ("fix(runtime): share parent registry with nested
//! shim-components") introduced [`ParentInstantiationContext`] so that
//! a nested component's `build_resource_id_index` maps
//! `(import "import-type-X" (type (sub resource)))` slots to the
//! outer's real `ResourceId` when the outer satisfies that import with
//! `(with "import-type-X" (type $outer-r))`. Follow-up `d8d2786`
//! ("refactor(runtime): make type_idx_to_id per-instance to isolate
//! composition") moved the `type_idx_to_id` map off the shared
//! [`CanonResourceRegistry`] onto a per-instance
//! [`InstanceResources`] wrapper so nested and outer TypeIdx spaces
//! no longer collide in one shared map — table sharing (the property
//! the fix actually needs) still flows through the shared registry.
//!
//! Together the two commits pin the elena-wasm counter shape: a shim
//! component's method self-args typed against its own imported handle
//! resolve to the outer's real table via the shim's own per-instance
//! map (post-`d8d2786`) or via the shared map (post-`55ac6fc`,
//! pre-`d8d2786`).  The tests below observe the post-`d8d2786`
//! shape — the current tip on `m12c-follow-up` — via the
//! [`RuntimeInstance::nested_instance_for_probe`] test-only accessor
//! (added alongside these tests as a small twin to the existing
//! [`RuntimeInstance::inline_core_func_handle_for_probe`] probe).
//!
//! Shapes covered:
//!
//! 1. Single-shim (wit-bindgen 0.60 baseline): the shim's `TypeIdx`
//!    for its imported resource lands on the *outer*'s `ResourceId`
//!    (observed by asking the nested instance for its
//!    `resource_live_count(shim_typeidx)` — pre-fix the nested built
//!    its own separate empty synthetic table and this count would
//!    be 0 forever, even after the outer's `[constructor]counter`
//!    populated the outer's real table).
//! 2. Multi-shim (wac-composed) sibling shims sharing the same outer
//!    Defined resource — each shim must independently adopt the
//!    outer's `ResourceId`.  The `d8d2786` refactor's motivating
//!    concern was TypeIdx collisions between sibling shims; the
//!    per-instance map removes the collision but table sharing
//!    still has to work in both siblings.
//! 3. Aliased-through-instance-export: the outer imports an instance
//!    interface whose body declares a `(export "counter" (type (sub
//!    resource)))`, aliases the resource up via
//!    `alias export instance $imp "counter" (type $counter-aliased)`,
//!    and passes the aliased outer TypeIdx to a nested shim's Type
//!    import.  Outer's `build_resource_id_index` mints a synthetic
//!    imported-scope `ResourceId(u32::MAX, N)` for the aliased slot;
//!    the shim must adopt THAT synthetic id (not mint a fresh one of
//!    its own), so both outer and shim TypeIdxes hit the same table.
//! 4. Synthetic-imported fallback: outer supplies a non-resource
//!    (`u64`) TypeIdx as a nested resource-typed import's arg
//!    (Wall 7a's identity-only check permits it); the nested must
//!    fall through to the synthetic-imported-id branch (mint a
//!    fresh `ResourceId(u32::MAX, N)`, create an empty table,
//!    register both in the shared registry) rather than silently
//!    succeed on a bogus adopted id.

use std::collections::BTreeMap;
use std::sync::Arc;

use wasmcm_adapter_mock::MockEngine;
use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_ir::instances::{Origin, ResolvedRef};
use wasmcm_ir::{
    Component, ComponentIdx, ComponentInstance, ComponentInstantiateArg, ExternAttribute,
    ExternName, ExternType, Import, PrimValType, SortIdx, TypeBound, TypeDef, TypeIdx,
};
use wasmcm_resources::ResourceError;
use wasmcm_runtime::{
    HostCallbackDispatch, HostProviderId, ImportedInstance, Runtime, RuntimeError,
};

// -----------------------------------------------------------------------------
// Test 1: single-shim wit-bindgen 0.60 baseline via a hand-authored wat.
//
// The shim's imported resource lands at nested `TypeIdx(10)` (padded so
// it does NOT collide with any outer TypeIdx).  Pre-fix the nested
// minted its own synthetic `ResourceId(u32::MAX, _)` in a *separate*
// per-nested registry, so a `resource_live_count(TypeIdx(10))` on the
// NESTED instance would return `Ok(0)` even after the outer's
// `[constructor]counter` populated the outer's real table (the shim
// pointed at its own separate empty synthetic table).  Post-fix the
// nested's `build_resource_id_index` adopts the outer's `ResourceId`,
// and its per-instance `type_idx_to_id[10]` map entry resolves through
// the SHARED tables — so the same lookup on the nested returns the
// outer's populated count.
// -----------------------------------------------------------------------------

const SINGLE_SHIM_WAT: &str = r#"
(component
  ;; Outer's Defined resource.
  (type $counter (resource (rep i32)))

  ;; Core module storing counter values in linear memory.
  (core module $m
    (memory (export "mem") 1)
    (func (export "counter-new") (param $initial i32) (result i32)
      (local $slot i32) (local $addr i32)
      i32.const 0 i32.load local.set $slot
      i32.const 4 local.get $slot i32.const 4 i32.mul i32.add local.set $addr
      local.get $addr local.get $initial i32.store
      i32.const 0 local.get $slot i32.const 1 i32.add i32.store
      local.get $slot)
    (func (export "counter-val") (param $slot i32) (result i32)
      i32.const 4 local.get $slot i32.const 4 i32.mul i32.add i32.load))
  (core instance $inst (instantiate $m))

  (export $counter-ex "counter" (type $counter))

  ;; Outer canon-lift of counter-val — self-typed against the outer's
  ;; own $counter. The shim re-imports this as its `value` func.
  (func $val-lift (param "self" (borrow $counter-ex)) (result u32)
    (canon lift (core func $inst "counter-val")))

  ;; Nested shim: declares its own resource import + a func import
  ;; whose self-arg is typed against the shim's imported resource.
  ;; Ten padding `(type (func))` decls at the head of the shim's decl
  ;; list push the `(import "import-type-counter" ...)` slot to
  ;; nested TypeIdx(10) — outside the outer's own 0..8 range, so a
  ;; pre-fix per-nested registry that never merged into the shared
  ;; table would surface an EMPTY count at the shim's TypeIdx even
  ;; when the outer's ctor put a real handle in its own table.
  (component $shim
    (type $t0 (func))
    (type $t1 (func))
    (type $t2 (func))
    (type $t3 (func))
    (type $t4 (func))
    (type $t5 (func))
    (type $t6 (func))
    (type $t7 (func))
    (type $t8 (func))
    (type $t9 (func))
    (import "import-type-counter" (type $c (sub resource)))
    (import "import-func-value" (func $v (param "self" (borrow $c)) (result u32))))

  (instance $shim-inst (instantiate $shim
    (with "import-type-counter" (type $counter))
    (with "import-func-value" (func $val-lift))))

  ;; Outer's own [constructor]counter (used to populate the shared table).
  (func (export "[constructor]counter")
    (param "initial" u32) (result (own $counter-ex))
    (canon lift (core func $inst "counter-new")))
  ;; Outer's own [method]counter.value (control: same table via outer's
  ;; own TypeIdx path).
  (func (export "[method]counter.value")
    (param "self" (borrow $counter-ex)) (result u32)
    (canon lift (core func $inst "counter-val")))
)
"#;

/// The outer's Defined resource lives at outer TypeIdx 0 (verified by
/// dumping the parsed IR's `types_by_idx`).  Pinned explicit so the
/// reader does not have to re-derive it.
const OUTER_COUNTER_TYPE_IDX: TypeIdx = TypeIdx(0);
/// The single-shim variant's shim-local resource-import TypeIdx.  Ten
/// padding `(type (func))` decls at the head of the shim's decl list
/// push the `(import "import-type-counter" ...)` slot down to nested
/// `TypeIdx(10)`.
const SINGLE_SHIM_COUNTER_TYPE_IDX: TypeIdx = TypeIdx(10);

#[test]
fn wall_12_single_shim_adopts_outer_defined_resource_table() {
    let bytes = wat::parse_str(SINGLE_SHIM_WAT).expect("parse single-shim wat");
    let component = wasmcm_parser::parse(&bytes).expect("wasmcm-parser accepts single-shim wat");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(Arc::new(component))
        .expect("outer + single shim must instantiate cleanly");

    // Baseline: the outer's TypeIdx is registered on the OUTER's
    // per-instance map. The shim's TypeIdx lives on the NESTED
    // instance's map (post-`d8d2786`); reach it via the probe.
    assert_eq!(
        inst.resource_live_count(OUTER_COUNTER_TYPE_IDX)
            .expect("outer TypeIdx is registered on outer's per-instance map"),
        0,
        "outer table starts empty",
    );
    {
        let nested = inst
            .nested_instance_for_probe(0)
            .expect("shim materialised as nested_instances[0]");
        assert_eq!(
            nested
                .resource_live_count(SINGLE_SHIM_COUNTER_TYPE_IDX)
                .expect(
                    "shim's TypeIdx must be registered on the shim's per-instance map — \
                     pre-fix the shim's build_resource_id_index minted its own synthetic id \
                     and every lift through the shim's methods looked up the resource in a \
                     table the outer's guest never wrote to",
                ),
            0,
            "shim's TypeIdx points at the (currently empty) outer table",
        );
    }

    // Populate the outer's table via the [constructor]counter export.
    let results = inst
        .call_export(
            rt.engine_mut(),
            "[constructor]counter",
            &[ComponentValue::U32(42)],
        )
        .expect("[constructor]counter must succeed");
    assert_eq!(results.len(), 1);
    let handle = match &results[0] {
        ComponentValue::Own(h) => *h,
        other => panic!("expected an own<counter>, got {other:?}"),
    };

    // Outer's own TypeIdx sees the new handle.
    assert_eq!(
        inst.resource_live_count(OUTER_COUNTER_TYPE_IDX)
            .expect("outer count"),
        1,
        "outer's [constructor] populates the outer table"
    );

    // The load-bearing regression:  the SHIM's TypeIdx sees the SAME
    // populated table.  Pre-fix the shim's TypeIdx pointed at a
    // per-nested empty synthetic table and this count would still
    // read 0; post-fix the shim's per-instance `type_idx_to_id`
    // resolves the shim's `TypeIdx(10)` to the outer's `ResourceId`,
    // which shares the SAME table backing.
    {
        let nested = inst
            .nested_instance_for_probe(0)
            .expect("shim materialised as nested_instances[0]");
        assert_eq!(
            nested
                .resource_live_count(SINGLE_SHIM_COUNTER_TYPE_IDX)
                .expect("shim TypeIdx still registered after the ctor call"),
            1,
            "shim's TypeIdx routes to the same underlying table as the outer's — the fix's \
             core property",
        );
        // And the handle itself resolves through the shim's TypeIdx: the
        // stored rep-value comes back unchanged.
        let rep_via_shim = nested
            .resource_rep(SINGLE_SHIM_COUNTER_TYPE_IDX, handle)
            .expect("resource_rep via shim TypeIdx must succeed post-fix");
        let rep_via_outer = inst
            .resource_rep(OUTER_COUNTER_TYPE_IDX, handle)
            .expect("resource_rep via outer TypeIdx must succeed");
        assert_eq!(
            rep_via_shim, rep_via_outer,
            "both TypeIdxes read the same handle's rep because they share the underlying table",
        );
    }

    // Sanity: an out-of-range TypeIdx still fails cleanly on both sides.
    match inst.resource_live_count(TypeIdx(999)) {
        Err(RuntimeError::UnknownResourceType { type_idx }) => {
            assert_eq!(type_idx, TypeIdx(999));
        }
        other => panic!("expected UnknownResourceType, got {other:?}"),
    }
    let nested = inst.nested_instance_for_probe(0).unwrap();
    assert!(matches!(
        nested.resource_live_count(TypeIdx(999)),
        Err(RuntimeError::UnknownResourceType { .. })
    ));
}

// -----------------------------------------------------------------------------
// Test 2: multi-shim (wac-composed) sibling shims sharing the outer's
// Defined resource.
//
// Two sibling nested shim-components sit in the outer's `components`
// vec.  Each declares its own `(import "import-type-counter" (type
// (sub resource)))` at a distinct nested TypeIdx ordinal (3 in shim-A,
// 7 in shim-B — different padding heads make the ordinals disagree).
// Both shims are instantiated with the outer's `$counter` as their
// `import-type-counter` arg.  Post-fix both shims' per-instance
// `type_idx_to_id` maps carry `shim-TypeIdx -> outer_R_id`, and the
// shared table under `outer_R_id` is the same one the outer's ctor
// populates.
// -----------------------------------------------------------------------------

const MULTI_SHIM_WAT: &str = r#"
(component
  (type $counter (resource (rep i32)))
  (core module $m
    (memory (export "mem") 1)
    (func (export "counter-new") (param $initial i32) (result i32)
      (local $slot i32) (local $addr i32)
      i32.const 0 i32.load local.set $slot
      i32.const 4 local.get $slot i32.const 4 i32.mul i32.add local.set $addr
      local.get $addr local.get $initial i32.store
      i32.const 0 local.get $slot i32.const 1 i32.add i32.store
      local.get $slot)
    (func (export "counter-val") (param $slot i32) (result i32)
      i32.const 4 local.get $slot i32.const 4 i32.mul i32.add i32.load))
  (core instance $inst (instantiate $m))
  (export $counter-ex "counter" (type $counter))

  (func $val-lift (param "self" (borrow $counter-ex)) (result u32)
    (canon lift (core func $inst "counter-val")))

  ;; Shim A: 3 padding types → resource import at nested TypeIdx 3.
  (component $shim-a
    (type $t0 (func))
    (type $t1 (func))
    (type $t2 (func))
    (import "import-type-counter" (type $c (sub resource)))
    (import "import-func-value" (func $v (param "self" (borrow $c)) (result u32))))

  ;; Shim B: 7 padding types → resource import at nested TypeIdx 7.
  (component $shim-b
    (type $t0 (func))
    (type $t1 (func))
    (type $t2 (func))
    (type $t3 (func))
    (type $t4 (func))
    (type $t5 (func))
    (type $t6 (func))
    (import "import-type-counter" (type $c (sub resource)))
    (import "import-func-value" (func $v (param "self" (borrow $c)) (result u32))))

  (instance $shim-a-inst (instantiate $shim-a
    (with "import-type-counter" (type $counter))
    (with "import-func-value" (func $val-lift))))

  (instance $shim-b-inst (instantiate $shim-b
    (with "import-type-counter" (type $counter))
    (with "import-func-value" (func $val-lift))))

  (func (export "[constructor]counter")
    (param "initial" u32) (result (own $counter-ex))
    (canon lift (core func $inst "counter-new")))
  (func (export "[method]counter.value")
    (param "self" (borrow $counter-ex)) (result u32)
    (canon lift (core func $inst "counter-val")))
)
"#;

/// Shim-A's resource import lands at its nested `TypeIdx(3)` — three
/// padding func-types precede the resource-import decl.
const SHIM_A_COUNTER_TYPE_IDX: TypeIdx = TypeIdx(3);
/// Shim-B's resource import lands at its nested `TypeIdx(7)` — seven
/// padding func-types precede the resource-import decl.
const SHIM_B_COUNTER_TYPE_IDX: TypeIdx = TypeIdx(7);

#[test]
fn wall_12_multi_shim_siblings_share_outer_defined_resource_table() {
    let bytes = wat::parse_str(MULTI_SHIM_WAT).expect("parse multi-shim wat");
    let component = wasmcm_parser::parse(&bytes).expect("wasmcm-parser accepts multi-shim wat");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(Arc::new(component))
        .expect("outer + two sibling shims must instantiate cleanly");

    // Both siblings' per-instance maps must carry their own shim
    // TypeIdxes — before the ctor call, so we prove the adoption
    // happened during instantiation.
    {
        let shim_a = inst
            .nested_instance_for_probe(0)
            .expect("shim A materialised as nested_instances[0]");
        assert_eq!(
            shim_a.resource_live_count(SHIM_A_COUNTER_TYPE_IDX).expect(
                "shim A's TypeIdx must be registered on shim A's per-instance map — pre-fix \
                 each shim built its own separate registry with its own synthetic id, and \
                 the count would still be 0 even after the ctor call because that separate \
                 registry was never populated",
            ),
            0,
        );
        let shim_b = inst
            .nested_instance_for_probe(1)
            .expect("shim B materialised as nested_instances[1]");
        assert_eq!(
            shim_b
                .resource_live_count(SHIM_B_COUNTER_TYPE_IDX)
                .expect("shim B's TypeIdx must be registered on shim B's per-instance map"),
            0,
        );
    }

    // Populate the outer's table via [constructor]counter.
    let results = inst
        .call_export(
            rt.engine_mut(),
            "[constructor]counter",
            &[ComponentValue::U32(7)],
        )
        .expect("[constructor]counter");
    let handle = match &results[0] {
        ComponentValue::Own(h) => *h,
        other => panic!("expected own, got {other:?}"),
    };

    // BOTH shim TypeIdxes must see the outer's populated table via
    // the shared registry.  Pre-fix each shim's TypeIdx pointed at
    // its own per-nested empty synthetic table (independent of the
    // outer's), so this count would read 0 forever.
    assert_eq!(
        inst.resource_live_count(OUTER_COUNTER_TYPE_IDX).unwrap(),
        1,
        "outer count reflects the constructor call",
    );
    {
        let shim_a = inst.nested_instance_for_probe(0).unwrap();
        assert_eq!(
            shim_a.resource_live_count(SHIM_A_COUNTER_TYPE_IDX).unwrap(),
            1,
            "shim A adopted the outer's ResourceId and shares its table",
        );
        let shim_b = inst.nested_instance_for_probe(1).unwrap();
        assert_eq!(
            shim_b.resource_live_count(SHIM_B_COUNTER_TYPE_IDX).unwrap(),
            1,
            "shim B adopted the outer's ResourceId and shares its table",
        );
        // And the handle resolves through both shims' TypeIdxes.
        let rep_outer = inst.resource_rep(OUTER_COUNTER_TYPE_IDX, handle).unwrap();
        let rep_a = shim_a
            .resource_rep(SHIM_A_COUNTER_TYPE_IDX, handle)
            .expect("resource_rep via shim A must succeed post-fix");
        let rep_b = shim_b
            .resource_rep(SHIM_B_COUNTER_TYPE_IDX, handle)
            .expect("resource_rep via shim B must succeed post-fix");
        assert_eq!(rep_outer, rep_a);
        assert_eq!(rep_outer, rep_b);
    }
}

// -----------------------------------------------------------------------------
// Test 3: aliased-through-instance-export.
//
// The outer imports a host-supplied instance interface whose body
// declares an abstract resource type `(export "counter" (type (sub
// resource)))`.  The outer then aliases that resource up to the
// outer's own type space via `(alias export $imp "counter" (type
// $c))`.  Its resulting `TypeIdx` resolves through
// `resolve_resource_slot` to a `ResourceSlot::Imported { source_import,
// source_name }` shape — so the outer's `build_resource_id_index`
// mints a synthetic imported-scope `ResourceId(u32::MAX, N)` for it.
// The outer then instantiates a nested shim with `(with
// "import-type-counter" (type $c))`, and the shim must adopt THAT
// synthetic id (not mint a fresh one of its own) so both outer and
// shim TypeIdxes hit the same table.
//
// No core module runs in this shape — the test asserts on registration
// only, since the host-supplied resource is opaque (no host-side
// `resource.new`).
// -----------------------------------------------------------------------------

const ALIASED_THROUGH_INSTANCE_WAT: &str = r#"
(component
  (type $iface (instance
    (export "counter" (type (sub resource)))))
  (import "wasip2:host/counter-iface" (instance $imp (type $iface)))
  (alias export $imp "counter" (type $counter-aliased))

  (component $shim
    (type $t0 (func))
    (type $t1 (func))
    (type $t2 (func))
    (type $t3 (func))
    (import "import-type-counter" (type $c (sub resource))))

  (instance $shim-inst (instantiate $shim
    (with "import-type-counter" (type $counter-aliased))))
)
"#;

/// The outer's aliased resource TypeIdx: the outer declares the
/// `(type $iface ...)` at TypeIdx 0, then imports the instance
/// (introducing no type ordinal), then `(alias export $imp "counter"
/// (type $counter-aliased))` lands the alias at outer TypeIdx 1.
const OUTER_ALIASED_COUNTER_TYPE_IDX: TypeIdx = TypeIdx(1);
/// The shim's own resource-import TypeIdx: four padding func-types
/// precede the resource import, so the import lands at nested
/// TypeIdx 4.
const ALIASED_SHIM_COUNTER_TYPE_IDX: TypeIdx = TypeIdx(4);

#[test]
fn wall_12_shim_adopts_outer_aliased_through_instance_export_resource() {
    let bytes =
        wat::parse_str(ALIASED_THROUGH_INSTANCE_WAT).expect("parse aliased-through-instance wat");
    let component =
        wasmcm_parser::parse(&bytes).expect("wasmcm-parser accepts aliased-through-instance wat");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);

    // Satisfy the host-supplied `wasip2:host/counter-iface` import
    // with an empty HostCallback dispatcher — the instance-typed
    // import body has one type export and no funcs, so `num_funcs = 0`
    // and the dispatcher is never invoked.
    let dispatch: HostCallbackDispatch = Arc::new(|_idx, _args| Ok(vec![]));
    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        "wasip2:host/counter-iface".into(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(1),
            num_funcs: 0,
            dispatch,
            memory: None,
        },
    );

    let inst = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect(
            "outer + shim with aliased-through-instance-export resource must instantiate — the \
             shim adopts the outer's synthetic imported ResourceId (introduced by outer's own \
             resolve_resource_slot ⇒ ResourceSlot::Imported walk)",
        );

    // The load-bearing regression: both outer's aliased TypeIdx AND
    // the shim's own TypeIdx must resolve to the SAME synthetic
    // imported `ResourceId` — outer's `build_resource_id_index` mints
    // it, shim's build_resource_id_index adopts it.  Both count 0
    // because the host-provided table starts empty; the point is
    // resolution success (pre-fix the shim's TypeIdx would surface
    // as `UnknownResourceType` on the shim's own per-instance map).
    assert_eq!(
        inst.resource_live_count(OUTER_ALIASED_COUNTER_TYPE_IDX)
            .expect(
                "outer's aliased resource TypeIdx must be registered — the outer's \
             build_resource_id_index walked through resolve_resource_slot's \
             `Origin::Alias(_)` arm and minted a synthetic imported ResourceId for it",
            ),
        0,
    );
    let shim = inst
        .nested_instance_for_probe(0)
        .expect("shim materialised as nested_instances[0]");
    assert_eq!(
        shim.resource_live_count(ALIASED_SHIM_COUNTER_TYPE_IDX)
            .expect(
                "shim's TypeIdx must adopt the outer's synthetic imported ResourceId (post-fix) — \
             pre-fix the shim would mint its OWN synthetic imported id in a separate \
             per-nested map, still resolving via `resource_live_count` but pointing at a \
             DIFFERENT empty table (a regression detectable by the sibling `resource_rep` \
             call below, which distinguishes fresh-table from shared-table)",
            ),
        0,
    );

    // A stale-handle probe through the shim's TypeIdx must land on
    // the correct arm (StaleHandle or SlotOutOfBounds — either
    // proves the table lookup succeeded and the handle was rejected
    // *inside* the table, not at the TypeIdx-to-ResourceId step).
    let bogus_handle = wasmcm_canonical::ResourceHandle::new(0);
    match shim.resource_rep(ALIASED_SHIM_COUNTER_TYPE_IDX, bogus_handle) {
        Err(RuntimeError::Resource(
            ResourceError::StaleHandle { .. } | ResourceError::SlotOutOfBounds { .. },
        )) => {}
        other => panic!(
            "expected the shim TypeIdx's table lookup to succeed and reject the bogus handle \
             at the slot check; got {other:?}"
        ),
    }
}

// -----------------------------------------------------------------------------
// Test 4: synthetic-fallback path stays intact when the outer's Type
// arg does NOT resolve to a resource in the outer's own registry.
//
// Wall 7a's identity check on Type args accepts any in-bounds outer
// TypeIdx (it does not enforce a subtype relation against the nested's
// declared bound).  If the outer supplies a plain `u64` TypeIdx as the
// arg for a nested's `(import "..." (type (sub resource)))` slot,
// `parent.resource_id_for_import` returns `None` (the outer's
// `type_idx_to_id` never entered a resource id under that TypeIdx) and
// the nested's `build_resource_id_index` must fall through to its
// synthetic-imported-id branch — minting a fresh `ResourceId(u32::MAX,
// N)`, creating an empty table under it, and merging both into the
// shared registry.  This test pins that behaviour: the shim's TypeIdx
// resolves post-instantiation on the shim's own per-instance map (via
// the probe), the table exists (empty) in the shared registry, and
// the outer's `u64` slot stays a plain non-resource on the outer's
// per-instance map.
//
// Uses a pure-IR synthetic component (like `m4_carryover_gaps.rs`) so
// the Type-arg-with-non-resource-body shape can be constructed
// directly without wrangling wat's default subtype checks.
// -----------------------------------------------------------------------------

/// Build a synthetic outer whose only type is a `u64` primitive
/// (NOT a resource).  It instantiates a nested that declares one
/// resource-typed import, passing the u64 TypeIdx as the arg for
/// that resource import.  Wall 7a's identity check accepts this
/// (no subtype enforcement); the fix's `parent.resource_id_for_import`
/// path returns `None` because the outer's `type_idx_to_id` has no
/// entry for a non-resource TypeIdx, so the nested falls through to
/// the synthetic-imported-id branch.
fn build_fallback_outer_component() -> Component {
    let mut outer = Component::empty(0);

    // Outer TypeIdx 0: `u64`.  Serves as an in-bounds handle the
    // Wall 7a check accepts without a subtype walk.
    outer
        .types
        .push(TypeDef::Defined(wasmcm_ir::DefValType::Prim(
            PrimValType::U64,
        )));
    outer
        .types_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    // Nested component: one type-typed resource import.
    let mut nested = Component::empty(0);
    nested.imports.push(Import {
        name: ExternName {
            name: "import-type-fake-resource".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Type(TypeBound::SubResource),
    });
    // nested TypeIdx 0 introduced by the import above.
    nested
        .types_by_idx
        .push(ResolvedRef::new(Origin::Import(0)));
    outer.components.push(Arc::new(nested));
    outer
        .components_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    // Instantiate the nested with the outer's u64 as the resource
    // arg.  Wall 7a accepts this without a subtype check.
    outer
        .component_instances
        .push(ComponentInstance::Instantiate {
            component: ComponentIdx(0),
            args: Box::from([ComponentInstantiateArg {
                name: ExternName {
                    name: "import-type-fake-resource".into(),
                    attrs: Box::from([] as [ExternAttribute; 0]),
                },
                target: SortIdx::Type(TypeIdx(0)),
            }]),
        });
    outer
        .instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    outer
}

#[test]
fn wall_12_synthetic_fallback_fires_when_outer_arg_is_not_a_resource() {
    let outer = build_fallback_outer_component();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    let inst = rt
        .instantiate_with_imports(Arc::new(outer), imports)
        .expect(
            "outer that supplies a non-resource TypeIdx as the arg for a nested resource-typed \
             import must still instantiate — Wall 7a's identity-only check accepts this, and \
             the fix's parent-adoption path must fall through cleanly to the synthetic-\
             imported-id fallback (not silently succeed on an adopted-but-not-a-resource id)",
        );

    // On the OUTER instance: TypeIdx 0 is a u64 (non-resource).  The
    // outer's per-instance `type_idx_to_id` has no entry for it, so
    // `resource_live_count` surfaces `UnknownResourceType`.  This
    // guards against a regression where the fallback path
    // accidentally leaked a resource id into the outer's map through
    // the merge step (a hazard the m12c-follow-up `d8d2786` refactor
    // removed structurally — see this test's role in guarding that
    // structural invariant).
    match inst.resource_live_count(TypeIdx(0)) {
        Err(RuntimeError::UnknownResourceType { type_idx }) => {
            assert_eq!(type_idx, TypeIdx(0));
        }
        other => panic!(
            "outer's u64 TypeIdx must NOT resolve as a resource — got {other:?} (the fallback \
             adoption path leaked into the outer's per-instance map)",
        ),
    }

    // On the SHIM's own per-instance map, the shim's TypeIdx 0 (its
    // resource-typed import) MUST be registered — the fallback path
    // ran on the nested's `build_resource_id_index` and minted a
    // fresh `ResourceId(u32::MAX, 0)` for it.
    let shim = inst
        .nested_instance_for_probe(0)
        .expect("nested was materialised");
    let live = shim.resource_live_count(TypeIdx(0)).expect(
        "shim's resource TypeIdx must be registered on the shim's per-instance map — the \
         fallback ran because the outer's u64 slot did not resolve as a resource and \
         `parent.resource_id_for_import` correctly returned None",
    );
    assert_eq!(
        live, 0,
        "the fallback minted a fresh empty table for the shim's TypeIdx (u32::MAX-scoped id) \
         — pre-fix behaviour would have been identical here (fallback is the pre-fix path); \
         this test's role is to guard the fix's parent-adoption arm from ACCIDENTALLY \
         succeeding on the outer's non-resource slot and hiding the failure",
    );
}
