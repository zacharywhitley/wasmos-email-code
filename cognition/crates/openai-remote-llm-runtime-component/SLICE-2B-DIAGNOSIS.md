# wasmos-compose slice-2b — RESOLVED 2026-09-18 (wasmos-compose 189169b9)

Fixed upstream: `analyze_source_drops` now applies the same type-ref
cascade-drop check the emit path uses.  See `wasmos-compose` commit
189169b9 for the fix (~30 LoC of additional type-ref resolution in
the analyze pass).  Verified end-to-end: `cargo run -p
text-generation-runner --bin compose-via-openai-remote` now produces
a valid 400 KB composed .wasm.

Historical trail below for anyone chasing similar shapes.

---

# wasmos-compose slice-2b — diagnosis for the openai-remote case

Reproducer: `cargo run -p text-generation-runner --bin
compose-via-openai-remote --release` after building
`text-generation-llm-adapter` +
`openai-remote-llm-runtime-component`.

Pre-validation bytes dumped with
`WASMOS_COMPOSE_DUMP_PASS4=/tmp/wasmos_slice2b_pass4.wasm`
env var.  `wasm-tools validate` on the dump reports:

    unknown type 24: type index out of bounds (at offset 0xbee)

## The exact byte

`wasm-tools dump` at offset 0xbee shows:

    0xbee | 42 07 02 03 | [type 8] Instance([
      Alias(Outer { kind: Type, count: 1, index: 24 }),
      Export { name: "descriptor", ty: Type(Eq(0)) },
      Type(Defined(Own(1))),
      Type(Defined(Tuple([Type(2), Primitive(String)]))),
      Type(Defined(List(Type(3)))),
      Type(Func(ComponentFuncType {
          async_: false, params: [],
          result: Some(Type(4))
      })),
      Export { name: "get-directories", ty: Func(5) }
    ])

This is the emitted `wasi:filesystem/preopens` instance type
(the interface exposing `get-directories()`).  It starts by
emitting an `Alias(Outer { count: 1, index: 24 })` — a
reference to type index 24 in the outer component-type
scope — then `Export "descriptor" (Type Eq(0))` says the
descriptor resource is equal to that outer alias.

## Why wasmparser rejects it

By the time wasmparser walks this alias, the outer component-
type scope has fewer than 25 types declared.  The alias
points at a type index that hasn't been lifted yet.

This is precisely the slice-2b failure mode the guard-rail
comment at `crates/wasmos-compose/src/native.rs` line 2909
describes:

> Known-bug sub-case (2026-09-14, kanidm-wasm slice-2b
> reproducer): the pass-4 wrapper emits a component-level
> `alias export N "context"` inside the reencoded top-level
> type section BEFORE the source's `context`-owning instance
> is imported at the wrapper — the alias references an
> instance-index that isn't yet in scope.
>
> Root cause is in the slice-10 canonical_aliases emission
> sequence — the alias is being written into the type-space
> reencoder's output stream before the instance imports it
> depends on are lifted.

The kanidm reproducer names `context`; my case names
`descriptor` (from `wasi:filesystem/types`).  Same class of
bug: **an outer-alias inside a source's re-encoded instance
type refers to a type that pass-4 hasn't yet declared in
the outer scope**.

## What the alias means to point at

The outer alias with `count: 1, index: 24` should point at
the `descriptor` resource type from `wasi:filesystem/types`
(the `wasi:filesystem/preopens` instance-type body needs it
to declare its `get-directories() -> list<tuple<descriptor,
string>>` export).

The satisfier component
(`openai_remote_llm_runtime_component.wasm`) imports both
`wasi:filesystem/preopens` and `wasi:filesystem/types`.
Slice-10's canonical-source picking selects one of them as
the source of truth for the `descriptor` type, and pass-4's
outer-import wrapper then emits their instance-type bodies
in some order.  The bug is that pass-4 emits the `preopens`
instance body (which references `descriptor` via the outer
alias) BEFORE emitting the `types` instance body that
introduces `descriptor` into the outer scope.

## The fix (deferred to wasmos-side)

The fix has to run in `wasmos-compose`, not on the
cognition side.  Rough shape:

1. Compute a dependency order over source-component
   instance-type reencodes, where source A depends on
   source B iff A's reencoded body emits an
   `Alias(Outer { kind: Type, index: N })` referring to a
   type introduced by B's reencoded body.
2. Emit sources in topological order per that graph.
3. If the graph cycles (rare — would require A and B to
   cross-reference each other's canonical types), fall back
   to the current plan-order emit + rely on the existing
   safety check for graceful degradation.

The precise-dependency graph infrastructure already exists
at `compute_canonical_dep_graph` (line 2286 of native.rs) —
it's used for the reencode loop's canonical-source picking
but doesn't yet drive the emit-order sequence pass-4 uses.

## Cognition-side status

- Both `openai_remote_llm_runtime_component.wasm` and
  `text_generation_llm_adapter.wasm` pass
  `wasm-tools validate`.
- Same category of bug likely blocks any composition mixing
  a wasi-heavy satisfier (wasi:http / wasi:nn / wasi:sockets)
  with an adapter that imports overlapping wasi:filesystem
  types.  See also `docs/b3-concrete-driver-design.md` for
  the parallel §18 hand-landmark pipeline case.
- Cognition-side sidesteps: use satisfiers with trivial
  outer-import graphs (mock / scripted variants compose
  fine).
- Cognition-side workarounds like reordering imports in the
  guest's `world.wit` don't reliably clear the failure
  because the ordering that trips pass-4 is the emit
  ordering inside wasmos-compose, not the source components'
  declared order.

## Filed by

Cognition session 2026-09-17.  Backed by
`/tmp/wasmos_slice2b_pass4.wasm` (387 KB, matched to
adapter + satisfier both compiled from
`main@8f24cba` / `4290b2e` / `a19d85b` / `7c13792`).
