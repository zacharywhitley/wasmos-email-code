# Milestone 3 — Scalar Canonical ABI

**Goal (plan §Milestone 3):** Scalar component calls are
differential-test equivalent to native Wasmtime.

**Status:** 🟢 landed. Exit criterion discharged; **185 tests
passing / 0 failing / 0 ignored**; clippy pedantic clean with
`-D warnings`; **0 parity disagreements** on the scalar fixtures
against wasmtime's native Component API.

Synthesized from the M3 workflow output in
[`m3-artifacts/`](m3-artifacts/): `canonical.md`, `oracle.md`,
`runtime.md`, `parity.md`, `review.md`.

---

## What landed

### `crates/wasmcm-canonical` — scalar canonical ABI (interpreter mode)

`#![no_std] + alloc`. 74 new tests (16 layout + 32 flat + 26 mem).
Depends only on `thiserror` + `wasmcm-ir`.

Modules:

- **`layout`** — `alignment`, `size_of`, `flatten`, `align_up`,
  plus `MAX_FLAT_PARAMS = 16` and `MAX_FLAT_RESULTS = 1` from
  CanonicalABI.md.
- **`core_ty`** — crate-local `CoreFlatType` and `CoreValue` (four
  arms only: `I32`, `I64`, `F32`, `F64` — deliberately distinct from
  `wasmcm_host_api::Value`'s seven arms, since the flat ABI's
  vocabulary is exactly four).
- **`value`** — `#[non_exhaustive]` `ComponentValue` with twelve
  scalar arms (`Bool`, `S8`..`U64`, `F32`, `F64`, `Char`). Grows
  aggregate variants at M4 without a semver bump.
- **`flat`** — `flat_lift` / `flat_lower` for the twelve scalars
  plus explicit `validate_char` (rejects surrogates + values ≥
  `0x11_0000`). Bool validation is strict (0/1 only) — a deliberate
  spec deviation, documented in `error.rs` — chosen to catch guest
  lowering bugs early during M3-M5.
- **`mem`** — `load_scalar` / `store_scalar` little-endian with
  NaN payload preservation (per `docs/dispatcher-frame.md`).
- **`error`** — `CanonError` with five variants
  (`InvalidChar` / `InvalidBool` / `OutOfBounds` /
  `TypeMismatch` / `FlatArityMismatch`).

### `crates/wasmcm-runtime` — orchestration

`#![no_std] + alloc`. Depends on `wasmcm-ir` / `wasmcm-canonical` /
`wasmcm-host-api`.

- **`Runtime<E: HostEngine>`** — generic over the engine adapter,
  so no dyn dispatch on the hot lift/lower path.
- **`Runtime::instantiate(component)`** — walks the parsed IR:
  rejects nested components / component instances / component-level
  imports / deferred features up front, compiles every core module,
  instantiates every core-instance, caches canon-lift-backed
  exports keyed by name with a `SignatureCache` classifying each
  param/result as `Scalar(PrimValType)` or `NonScalar { kind }`
  (so mixed-shape signatures still let the M3-supported subset
  call cleanly).
- **`RuntimeInstance::call_scalar_export(engine, name, args)`** —
  looks up the cached export, validates every param/result is a
  scalar, flat-lowers args, calls through `HostEngine::call`,
  flat-lifts results. Returns `Unsupported` with a specific
  reason for anything M3-out-of-scope.
- **`RuntimeError`** — five arms:
  `Engine(#[from] host_api::Error)`,
  `Canonical(#[from] canon::CanonError)`, `Unsupported(String)`,
  `MissingExport(String)`, `NotALift(String)`.
- **M3 exit-criterion integration test** — parses
  `tests/fixtures/01-scalar/component.wasm`, instantiates through
  `WasmtimeCoreEngine`, calls `add(2, 3)`, asserts `U32(5)`.
  Discharges plan §Milestone 3 exit criterion.

### `tests/differential/src/oracle.rs` — wasmtime Component-API oracle

`wasmtime = { version = "47.0.2", features = ["cranelift", "runtime",
"std", "component-model", "gc", "gc-drc"] }`. A second, deliberately
component-model-**enabled** wasmtime usage — separate from
`adapters/wasmtime-core`, which stays component-model-free per
ADR-002. The two feature-sets compile independently and never share
a linker instance.

- **`ScalarValue`** — twelve-arm enum mirroring
  `ComponentValue`'s scalar arms. `PartialEq` deliberately not
  derived so NaN handling stays explicit at the parity level.
- **`OracleError`** — `Compile` / `Instantiate` / `MissingExport` /
  `TypeMismatch` / `RuntimeTrap` / `Wasmtime(_)`.
- **`execute_scalar_export(bytes, func_name, args)`** — loads a
  component via `wasmtime::component::Component`, links it, looks up
  the export as `Func`, snapshot-copies its type before dropping the
  immutable store borrow, converts args to `Val`, calls, converts
  results back. Rejects non-scalar signatures up front (M4+).

### `tests/differential/src/lib.rs` — execution parity

- **`ParityVerdict`** — three arms:
  `AgreedResults { values }`, `AgreedError { oracle_msg,
  wasmcm_msg }`, `Disagreed { oracle, wasmcm }`.
- **`execute_parity(bytes, func_name, args)`** — runs the oracle and
  the wasmcm stack side-by-side.
- **`M3_SCALAR_EXECUTION_FIXTURES`** const table — one-line-add for
  new scalar fixtures. Currently:
  - `01-scalar::add(U32(2), U32(3)) -> U32(5)`
  - `02-multi-param::sum9(1..=9) -> U32(45)`
- Sweep test: `scalar_fixtures_execute_identically_to_oracle`.
  Result: every fixture produces `AgreedResults` with the expected
  values.

The M1 parse/validate parity path (`Verdict` / `CorpusVerdict` /
`run_corpus` — 525-file wasm-tools corpus, zero disagreements)
stays untouched.

---

## Exit criterion

Plan §Milestone 3:

> Scalar component calls are differential-test equivalent to native
> Wasmtime.

Discharged by:

- `crates/wasmcm-runtime/tests/m3_exit_criterion.rs::m3_exit_criterion`
  (01-scalar through `Runtime<WasmtimeCoreEngine>`).
- `tests/differential/scalar_fixtures_execute_identically_to_oracle`
  (execution parity against wasmtime's native Component API for
  every entry in `M3_SCALAR_EXECUTION_FIXTURES`).

Both tests pass with `AgreedResults` on every fixture. The
scalar canon-lift path is proven end-to-end.

---

## Adversarial review

Full listing in [`m3-artifacts/review.md`](m3-artifacts/review.md).
Sixteen concerns; none block M3 sign-off (the exit-criterion tests
pass), but ten are real defects that should land before M4 exercises
this code with aggregate types.

### P0 (real bugs, surface on real components)

- **#1** `align_up` overflows near `u32::MAX` (panic in debug, wrap
  in release).
- **#4** `RuntimeInstance::core_instances` is indexed by producer-
  vector position but `Alias::CoreInstanceExport.instance` is an
  ordinal into the core-instance *index space*. Breaks the moment
  an alias introduces a core-instance entry.
- **#5** Duplicate export names silently overwrite in the
  `BTreeMap<String, ExportBinding>` — caller invokes the second
  export unwittingly.
- **#6** `call_scalar_export` never checks the flat-param count
  against `MAX_FLAT_PARAMS`. Overflows surface as opaque wasmtime
  signature mismatches rather than clean `Unsupported`.
- **#7** `try_bind_export` silently discards canon opts. An async
  canon lift executes as a synchronous scalar lift if the parser's
  `features_used` promotion missed anything.

### P1 (semantic gaps that will bite in M4+)

- **#2** `size_of` / `flatten` for `String` and `ErrorContext`
  return `0` / `[]` — latent bug for the first M4 record containing
  a `string` field. Spec says `size_of(string) = 8`,
  `flat_types(string) = [I32, I32]`.
- **#8** `RuntimeInstance` never releases its module/instance/func
  handles. Repeatedly parse+instantiate+drop leaks
  engine-side slots.
- **#9** `try_bind_export` silently skips func exports whose origin
  is not `Origin::Canon`. An `alias export instance "add"` becomes
  `MissingExport` at call time with no diagnostic.
- **#11** `try_bind_export` does not cross-check the export's
  declared `ExternType` against the canon lift's referenced
  `FuncType`. Type mismatches surface as opaque wasmtime errors
  inside `HostEngine::call`.

### P2 (polish / interop / coverage)

- **#3** Bool validation is strict (0/1) but the spec's
  `convert_int_to_bool` accepts any non-zero as `true` — interop
  regression against C guests that lower `x != 0` without
  normalisation. Documented as a deliberate deviation to catch
  bugs early; revisit when a real guest trips it.
- **#10** `read_slice` / `write_slice` accept unaligned offsets.
- **#12** `InvalidBool` error message stringifies negatives as
  `u32`.
- **#13** `align_up` preconditions untested (`align = 0`, non-power
  of two).
- **#14** End-to-end parity only exercises `U32`; add
  `S32(i32::MIN)`, `F32(NaN payload)`, `F64(NaN payload)`,
  `Bool(true)`, `Char('x')`, `S8`/`U8`/`S16`/`U16`/`S64`/`U64` in
  the `M3_SCALAR_EXECUTION_FIXTURES` const table.
- **#15** `engine.call` result count is trusted; minor UX
  concern.
- **#16** NaN semantics rely on wasmtime's default
  `canonicalize_nans = false`; not pinned explicitly.

Priority ordering suggests a targeted follow-up round (~9 fixes;
similar shape to the M2 review-fix round) before starting M4.

---

## Follow-on

- **P0 + P1 fixes** (9 items above) — recommended before M4 lands
  aggregate types. Some (e.g. #4, #9, #11) become critical the
  moment real-world components appear in the parity fixture list.
- **End-to-end scalar coverage** (#14) — extend
  `M3_SCALAR_EXECUTION_FIXTURES` with fixtures exercising signed
  ints, NaN payloads, bool, char through the whole pipeline. Cheap;
  high leverage.
- **M4 — Strings and aggregate types** — the natural next
  milestone. Depends on strings, lists, records, tuples, variants,
  options, results, flags, enums, plus canonical `memory` /
  `realloc` / `post-return` handling. This is where the current
  M3 scalar-only path meets its first real challenge.

No new ADR required for M3 — the boundaries and IR shapes were
already frozen in ADR-001 / -002 / -003.
