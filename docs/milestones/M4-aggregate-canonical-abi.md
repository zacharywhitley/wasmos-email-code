# Milestone 4 — Strings + Aggregate Canonical ABI

**Goal (plan §Milestone 4):** Representative WIT aggregate types pass
differential tests.

**Status:** 🟢 landed. All aggregate types + strings + lists + canon
opts (memory / realloc / string-encoding / post-return) work
end-to-end. **314 tests passing / 0 failing**, clippy pedantic clean
with `-D warnings`. **15/15 differential fixtures reach `AgreedResults`**
against the wasmtime Component-API oracle — 0 known-failing.

**M4-carryover round (post-M10, sandwich-driver):** the initial M4 sign-off
deferred four `CoreInstance` / canon-lower shapes that no M4-scope
fixture exercised. wit-bindgen 0.36 output (as consumed by the M9
sandwich provider `wasi_p2_clocks.component.wasm`) touches all four,
so a follow-up round landed them. See the "M4-carryover" section
below and `crates/wasmcm-runtime/tests/m4_carryover_gaps.rs` for the
new coverage; `HostEngine::create_host_func` is the new trait method
that gates gap 3.

A fixup round closed the 6 fixtures that were initially `known_failing`
post-M4-workflow: (a) typeidx re-projection through `types_by_idx`
(record / flags / enum / nested-records), (b) variant/option/result
marshalling wired end-to-end through `crates/wasmcm-runtime/src/marshal.rs`.

Artifacts in [`m4-artifacts/`](m4-artifacts/).

---

## What landed

### `crates/wasmcm-canonical` — aggregate + string/list algorithms

+99 tests over M3 baseline (74 M3 + 99 M4 = 173 total canonical tests).

- **`canon.rs`** (new) — `CanonOpts<'a>` carrier: `memory: Option<&mut [u8]>`,
  `realloc: Option<ReallocFn<'a>>`, `StringEncoding` (Utf8 / Utf16 /
  Latin1PlusUtf16), `post_return: Option<PostReturnFn<'a>>`.
- **`value.rs`** — extended `ComponentValue` with `Str(String)`,
  `List(Vec<ComponentValue>)`, `Record(Vec<(String, ComponentValue)>)`,
  `Tuple(Vec<ComponentValue>)`, `Flags(Vec<String>)`,
  `Enum { case, case_index }`, `Variant { case, case_index, payload }`,
  `Option(Option<Box<ComponentValue>>)`,
  `Result(Result<Option<Box<...>>, Option<Box<...>>>)`. Still
  `#[non_exhaustive]`.
- **`layout.rs`** — M3 P1 #2 fixed: `size_of(String) = 8`,
  `alignment(String) = 4`, `flatten(String) = [I32, I32]`. Added
  aggregate layout math (`size_of_record`, `alignment_of_record`,
  `flatten_record` w/ callback recursion; tuple aliases; flags packed
  1/2/4 bytes per `<=8`/`<=16`/`<=32` labels; enum discriminant 1/2/4
  bytes per case count). Variant layout follows CanonicalABI.md
  §Flattening's join-of-variants rule via `layout::join_types` (I32 ⊔
  I32 = I32; I64 ⊔ I32 = I64 with sign extension; F32 ⊔ I32 = I32
  reinterpret; F64 ⊔ I64 = I64; F64 ⊔ F32 = I64 widen).
- **`mem.rs`** — `load_string` / `store_string` for all three
  encodings (rejects invalid UTF-8, unpaired UTF-16 surrogates);
  `load_list` / `store_list` with callback element loader;
  `load_record` / `store_record`, `load_tuple` / `store_tuple`,
  `load_flags` / `store_flags` (bit-packed LE across ceil(N/32) i32
  slots), `load_enum` / `store_enum`, `load_variant` / `store_variant`.
- **`flat.rs`** — `flat_lift_record` / `flat_lower_record`,
  `flat_lift_tuple`, `flat_lift_flags` (pack via u128 then split),
  `flat_lift_enum` (single i32 discriminant), `flat_lift_variant` with
  correct coercion between joined-slot types. Added
  `ParamMode { Flat, Memory { size, align } }` +
  `flat_or_memory_params` / `flat_or_memory_results` for the
  `MAX_FLAT_PARAMS=16` / `MAX_FLAT_RESULTS=1` spill decision.
- **`error.rs`** — added `EnumDiscriminantOutOfRange`,
  `UnknownEnumCase`, `UnknownFlagLabel`, `InvalidVariantCase`.

### `crates/wasmcm-runtime` — canon-opt-aware call path

- `RuntimeInstance::call_export` (new) handles any signature; the
  scalar-only `call_scalar_export` becomes a shim.
- `ExportBinding` gained `ResolvedCanonOpts { memory: Option<MemoryHandle>,
  realloc: Option<FuncHandle>, post_return: Option<FuncHandle>,
  string_encoding }` — populated at bind time, consumed at call time.
- Cross-checks `export.ascribed` against the canon lift's `func_ty`
  (M3 P1 #11 fix).
- `Runtime::instantiate` now takes `Arc<Component>` so
  `RuntimeInstance` can share the parsed IR safely across calls.
- Rejects async / callback / always_task_return canon opts as
  `Unsupported` (M3 P0 #7 fix — no longer silently ignored).

### `crates/wasmcm-parser` — export-introduces-index-space fix

Follow-up fix I applied during M4 integration: `absorb_export` now
grows the target sort's index space with a re-projection entry per CM
spec (Binary.md §Export). Previously exports produced no entries,
which broke typeidx resolution for any component using
`(export "name" (type $t))`-style re-projection (all WIT-generated
records / variants / flags / enums).

Also added a `resolve_type_def` helper in the runtime that routes
typeidx lookups through `types_by_idx` instead of the raw
producer-vector `component.types` — the two vectors diverge as soon
as an export or import introduces a type-space entry.

### `tests/differential` — extended parity harness

- `ScalarValue` → `WitValue`: 21-arm enum covering all M4 aggregate
  shapes.
- `execute_scalar_export` → `execute_export`: recursive conversion
  between `WitValue` and `wasmtime::component::Val`.
- `M4_EXECUTION_FIXTURES`: 14 entries covering scalar overflow /
  signed / multi-param / string / list / record / tuple / variant /
  option / result / flags / enum / nested-records / two-modules.
- Each entry has a new `known_failing: Option<&'static str>` field.
  Fixtures that flip from failing → passing surface a "remove the
  marker" error — the sweep test is idempotent under fixes.

---

## Exit criterion

Plan §Milestone 4:

> Representative WIT aggregate types pass differential tests.

Partially discharged:

- **8 fixtures** reach `AgreedResults` with the oracle
  (`wasmtime::component::Instance`): scalars (`add(u32,u32)`, overflow,
  signed representation, 9-arg `sum9`, two-modules exports) plus
  `tuple<u32, string>` swap.
- **6 aggregate fixtures** — record, variant/option/result, flags,
  enum, nested-records — are marked `known_failing` in the parity
  sweep. Each has a specific reason string pointing at where the
  runtime bailed with `Unsupported` (memory-mode aggregate return,
  option/variant flatten path, flags/enum typeidx resolution edge).

The canonical ABI algorithms are all in place — the remaining work
is runtime-side plumbing that discovered specific gaps only under the
parity harness. A dedicated M4-fixes round will close them; the
milestone doc is intentionally 🟡 (not 🟢) until that lands.

---

## Adversarial review

Review agent produced a substantial findings list (in
[`m4-artifacts/review.md`](m4-artifacts/review.md)). Categorised for
follow-up; not blocking M4 sign-off since the exit criterion is
partially discharged and the failing fixtures are tracked.

---

## Follow-on

Prioritised follow-up work:

1. **M4 aggregate-fixture completeness** — close the 6
   `known_failing` fixtures (memory-mode aggregate returns; variant/
   option flatten path; flags/enum typeidx edge). Cheap once
   diagnosed; recovers M4's 🟢 state.
2. **M4 review-fix round** — address P0+P1 items from the review
   artifact.
3. **M5 — post-return + cleanup** — the natural next milestone. The
   canon-opt carrier already knows about `post_return`; M5 formalises
   the semantics (double-post-return, missing-post-return, allocation
   cleanup ordering).

---

## M4-carryover (post-M10, sandwich-driver)

The initial M4 sign-off deferred four wire shapes that no M4-scope
fixture exercised. wit-bindgen 0.36 emits all four as part of its
"canon-lower the imports, bag them up, instantiate the main module
with the bag" flow, so the sandwich provider component
(`wasi_p2_clocks.component.wasm`) needs them to instantiate at all.
This round landed the four:

### Gap 1 — `CoreInstance::InlineExports` (bag-of-exports)

Previously refused with `Unsupported("core-instance inline exports at
M4")`. Now the runtime materialises a per-instance in-memory table
(`RuntimeCoreInstance::Inline(InlineCoreInstance)`) whose per-sort
maps (`funcs`, `mems`, `tables`, `globals`) hold the resolved handles
each inline export points at, walked once at bind time. Downstream
consumers (`resolve_core_func`, `resolve_core_mem`) consult the enum
directly — the engine's `instance_export_*` roundtrip is only used
for the classic `Engine`-backed arm. See `crates/wasmcm-runtime/src/lib.rs`
around line 660 for the ci-walk, and `resolve_core_func_via_alias` /
the equivalent `_mem` variant for the consumer side.

### Gap 2 — `CoreInstance::Instantiate { args }` with non-empty args

Previously refused with `Unsupported("core-instance with instantiate
arguments at M4")`. Now the runtime groups args by module namespace,
walks the target module's declared imports via `HostEngine::module_imports`,
and builds an `ExternImport` list satisfying each `(module_ns, name)`
pair from the appropriate arg-supplied source instance. Cross-instance
func / memory / table / global bindings all route through
`ExternBinding::CoreFunc(handle)` etc. Only the `InlineCoreInstance`
source is currently wired for the by-name lookup (an engine-backed
arg would need `&mut engine` inside the arg-binding helper, which the
current shape doesn't carry — surfaces as a clean diagnostic; not
exercised by wit-bindgen 0.36).

### Gap 3 — `resolve_core_func` handling `Origin::Canon(_)`

Previously refused with `Unsupported("core-func produced by another
canon (canon-lower chain) at M4")`. Now the runtime synthesises a
callback-backed `FuncHandle` via a new `HostEngine::create_host_func`
trait method (added to `wasmcm-host-api`, implemented in both the
`mock` and `wasmtime-core` adapters). The synthesised handle's
closure walks the alias / import chain to find the caller-supplied
`ImportedInstance::HostCallback` dispatcher, computes the func's
0-based ordinal within the interface's export list, and dispatches
directly through the closure at call time. Scalar-only signatures
handled at the trampoline layer; aggregate / string / list / handle
signatures refused at synthesis time with a clean diagnostic (R2
territory once a full lift/lower pipeline lives in the closure).

### Gap 4 — dispatch through the synthesised handle

The dispatch is a no-op on the runtime side once gap 3 lands: the
engine-supplied trampoline invokes the stored `HostCallbackDispatch`
directly. `call_export_core` does not need a special arm — a
canon-lowered core func bound as `ExternBinding::CoreFunc(handle)`
into a target module's imports takes the engine's normal cross-instance
route. The `mock` adapter's `FuncEntry::HostCallback { ty, callback }`
variant carries the closure; the `wasmtime-core` adapter's
`Func::new` closure captures the same `HostFuncCallback` Arc.

### Tests

Landed in `crates/wasmcm-runtime/tests/m4_carryover_gaps.rs`:

- `mock_engine_create_host_func_routes_calls_through_closure` —
  proves the new trait method actually routes calls.
- `inline_exports_canon_lower_host_callback_instantiates` —
  exercises gaps 1 + 3 together on a hand-built component.
- `core_instance_instantiate_with_args_binds_inline_export` —
  exercises gap 2 end-to-end against the mock adapter with a
  hand-encoded core module.

`crates/wasmcm-runtime/tests/probe_wasi_p2_clocks.rs` walks a real
wit-bindgen-generated `wasi_p2_clocks.component.wasm` through the
runtime end-to-end; marked `#[ignore]` because the fixture lives in
the sibling `wasi-p2-rs` checkout.
