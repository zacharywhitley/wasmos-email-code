# Phase 5.2 — `Value::Resource` API growth + resource fixture

**Status:** design landed 2026-08-28. Execution deferred to a concrete workload trigger (per Phase 4-preflight's "resource-carrying Value variant is deferred until a workload asks" discipline).
**Preceded by:** [Phase 3b positive-path fixture landing](../../adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md) — Phase 3b closed primitive + compound Value coverage; only `Value::Resource` remains uncovered.

## The gap

Post-Phase-3b, the fixture covers all 20 Value variants EXCEPT `Value::Resource`:

| Variant | Covered | How |
|---|---|---|
| Bool, S8-S64, U8-U64, F32, F64, Char, String | ✓ | add, sum-list, divide, find, translate, area, describe-day, mix-numeric |
| List, Result, Option, Record, Variant, Enum, Tuple | ✓ | sum-list, divide, find, translate, area, describe-day, mix-numeric |
| **Resource** | ✗ | not yet in the abstraction |

Per `runtime/api/src/value.rs` module doc: *"Resource values ([`crate::Resource`], [`crate::ResourceAny`]) are represented as their own separate types; a resource-carrying [`Value`] variant is deferred until a workload asks."*

Per the v48 adapter's `value.rs`:
```rust
Val::Resource(_) => return Err(unmodelled("Val::Resource")),
```

So the check that would exercise `Value::Resource` can't be written today — the abstraction refuses to marshal it. Phase 5.2 is the design of the API growth to close this gap.

## What already exists

`runtime/api/src/resource.rs` ships two standalone types:

- **`Resource<T>`** — typed opaque handle. Corresponds to `wasmtime::component::Resource<T>`. Used by wasmos, wasm-cm, girder in the Phase 0 inventory.
- **`ResourceAny`** — untyped. Corresponds to `wasmtime::component::ResourceAny`. Used by ducklink for cross-boundary handles where the compile-time type is not known.
- **`ResourceTable`** — ADR §8 opaque wrapper around `wasmtime::component::ResourceTable`.

These types exist as first-class in the API but are not embedded in `Value`. That's the gap.

## Design tension — Clone-ability

`Value` today is `Clone`. Putting a resource handle inside a Clone `Value` variant is tricky because:

- `wasmtime::component::ResourceAny` is NOT `Clone`. It represents ownership of a store-resident handle; cloning would either double-free or require a store-mediated `.borrow()` operation that produces a new borrow handle.
- Resource handles have lifetime discipline tied to the `wasmtime::Store` they live in. A `Value` that outlives its store is a use-after-free waiting to happen.

Two design paths:

### Path R1 — `Arc<Mutex<ResourceAny>>` + phantom lifetime

Wrap the resource in `Arc<Mutex<ResourceAny>>` inside a new `Value::Resource(ResourceAny)` variant where `ResourceAny` is the API-side opaque type (not wasmtime's). Adapter-side, the `ResourceAny` wraps `Arc<Mutex<wasmtime::component::ResourceAny>>` — `Clone` on the outer type just clones the `Arc`; the underlying handle stays singular.

- **Wins:** `Value` stays `Clone`. Handle uniqueness preserved.
- **Costs:** Every resource-touching adapter call must lock the mutex — real synchronization overhead. Lifetime is not enforced at the type level; a `Value::Resource` whose store has dropped becomes a stale handle that traps on next use.

### Path R2 — `Value::Resource(ResourceHandleId)` — id-mediated indirection

Add a new `Value::Resource(u64)` variant carrying an opaque handle ID. The adapter owns a per-store `HashMap<u64, ResourceAny>` that Value ↔ Val marshalling consults. The `Value` itself carries no handle state — just an identifier.

- **Wins:** `Value` stays trivially `Clone` (u64). Adapter owns lifecycle entirely. No mutex needed.
- **Costs:** Introduces adapter-side per-store state that needs cleanup. The id is meaningless outside its originating store (cross-store `Value::Resource(id)` is a bug — needs a store-id check). Every marshal ↔ unmarshal walks the map.

### Path R3 — Split `Value` — introduce `OwnedValue` vs `Value`

Add a new type `OwnedValue` that carries the resource variant (non-Clone). `Value` stays Clone for the primitive+compound cases. `Instance::call_export` grows a sibling `call_export_owned` that takes `Vec<OwnedValue>`; the current `call_export` continues to work for resource-free calls.

- **Wins:** Type system enforces resource-lifetime discipline via `!Clone`. Old call surface stays untouched.
- **Costs:** Bifurcates the Value surface. Consumers who deal with resources use a different call fn. Every consumer that MIGHT deal with resources needs to switch.

## Recommended path — R2 (id-mediated) with a store-id guard

R2 is the smallest surgery that preserves Clone-ness AND doesn't leak wasmtime types AND provides a natural failure mode (unknown id → clean error, not UAF). The store-id guard closes the cross-store misuse hole: each `Value::Resource(id)` carries a `store_id: u64` alongside the handle id, and marshal-back fails cleanly if the store_id doesn't match the adapter's current store.

Concretely:

```rust
// In runtime/api/src/value.rs:
pub enum Value {
    // … existing variants …
    /// A resource handle. Opaque to consumers; the adapter mediates
    /// lifecycle. The `store_id` guard catches cross-store misuse at
    /// marshal-back time (returns Internal error rather than UAF).
    Resource {
        store_id: u64,
        handle_id: u64,
    },
}
```

Adapter-side (v48 + edge), the `AdapterHostState` grows a `resources: HashMap<u64, ResourceAny>` and a per-store `store_id`. Val → Value marshal registers the resource in the map and produces `Value::Resource { store_id, handle_id }`. Value → Val marshal checks store_id + looks up handle_id and drops it from the map (single-consume semantics — matches wasmtime's ownership model).

**Store-id source:** `AdapterHostState` gets an atomic counter that increments per adapter construction — collision-free within a process.

## Phase 5.2 execution scope

Steps to land:

1. `runtime/api/src/value.rs`:
   - Add `Resource { store_id: u64, handle_id: u64 }` variant.
   - Add `"resource"` to the type-name dispatch.
   - Update the module doc to say the resource-carrying variant IS available; consumers deal with store-id + handle-id round-trips.
2. `runtime/api/src/resource.rs`:
   - Keep `Resource<T>` and `ResourceAny` (still useful for typed handle work outside call_export).
   - Add a small module doc noting the Value::Resource variant is the marshalled-call path.
3. `runtime/wasmtime/v48/src/host_state.rs`:
   - `AdapterHostState` gets `resources: BTreeMap<u64, wasmtime::component::ResourceAny>`, `next_handle_id: u64`, `store_id: u64` (from an atomic counter).
4. `runtime/wasmtime/v48/src/value.rs`:
   - Val::Resource(ra) → Value::Resource { store_id, handle_id } — register `ra` in the map under a fresh id.
   - Value::Resource { store_id, handle_id } → Val::Resource(ra) — check store_id, look up + remove from map (single-consume), yield the underlying `ResourceAny`. On mismatch or missing id, return `RuntimeError::Internal` naming the cross-store or double-consume error.
5. Same in the edge adapter.
6. `runtime/fixtures/wit/world.wit` grows a `resource counter` with a constructor, `increment: func() -> s32`, and `value: func() -> s32`. Also grow the world with `make-counter: func(initial: s32) -> counter` and instance methods.
7. `runtime/fixtures/src/lib.rs` implements the resource.
8. `runtime/conformance/src/checks/cargo_component_fixture.rs` gains `counter_resource_round_trips_construct_call_and_drop` — constructs a counter with initial=5, calls `increment` returning 6, then `value` returning 6, then drops.
9. Conformance suite: 43 → 44 checks. Verified on both v48 + edge; differential green.

Estimated effort: 4-6 hours of careful adapter work (the value.rs marshal round-trip is the load-bearing new code), plus fixture + check. Multi-turn scope.

## Alternative — start with a smaller resource fixture

If the full construct/call/drop round-trip is too large, a smaller first landing is a *host-imported* resource:

- Fixture WIT: `world adder { import counter: interface { resource counter { constructor(s32); value: func() -> s32; } } export use-counter: func() -> s32; }` — guest calls into a host-provided resource.
- Host registers a `HostCall` for the counter interface that manufactures resources.
- Check verifies the guest's `use-counter` returns the expected value.

Smaller because the ADAPTER doesn't need to marshal a resource in either direction — the resource lives on the host side, and the guest calls into it via imported methods. But this doesn't exercise `Value::Resource` at the call_export boundary — it just exercises host-imported-resource handling.

Full guest-exported resource (the original scope) is the honest coverage; the smaller first landing is a stepping stone if the full round-trip proves too risky.

## Trigger for execution

Per the same discipline Phase 4.8 + 4.7.b + 5.1 use: land when a concrete workload asks for `Value::Resource` marshalling through `Instance::call_export`. Candidates:

- Ducklink migration (per Phase 0 inventory: ducklink is the only inventory-motivated `ResourceAny` consumer for cross-boundary connection handles).
- A wasmos-daemon workflow that instantiates a component with a resource-typed WIT world and needs to drive it dynamically.
- A conformance-suite completeness push (self-generated trigger — the coverage matrix in the current cargo_component_fixture module doc gets a `Value::Resource` row when this lands).

Absent a concrete trigger, the abstraction's `Value::Resource(_)` = "unmodelled" error stays truthful: no consumer today can pass a resource through `call_export`; the abstraction refuses cleanly.

## Non-goals

- Not designing `Resource<T>` typed handles at the Value level. Typed resource handles remain a separate `Resource<T>` type; consumers who want type-safety use `Resource<T>::from_impl` outside the Value marshal path.
- Not implementing async resource operations. Resource constructor + method calls follow the existing sync surface (`call_export` is sync-inside-async today; resource methods marshal through the same path).
- Not adding cross-store resource transfer. Store-id guard REJECTS cross-store; correct handling would need a proper resource transfer protocol which is out of scope for this landing.

## Verification target (when executed)

- `cargo test -p wasmos-runtime-api`: existing 9 tests + 1 new (`Value::Resource` shape) = 10.
- `cargo test -p wasmos-runtime-wasmtime-v48`: existing 25 tests + adapter-side resource marshal tests.
- `cargo test -p wasmos-runtime-wasmtime-v48 --test conformance`: 43 → 44.
- Same on edge.
- Differential: still parity.
