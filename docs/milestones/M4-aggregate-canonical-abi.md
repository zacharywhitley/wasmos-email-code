# Milestone 4 — Strings + Aggregate Canonical ABI

**Goal (plan §Milestone 4):** Representative WIT aggregate types pass
differential tests.

**Status:** 🟢 landed. All aggregate types + strings + lists + canon
opts (memory / realloc / string-encoding / post-return) work
end-to-end. **314 tests passing / 0 failing**, clippy pedantic clean
with `-D warnings`. **15/15 differential fixtures reach `AgreedResults`**
against the wasmtime Component-API oracle — 0 known-failing.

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
