# Milestone 7 — Full Synchronous Composition

**Goal (plan §Milestone 7):** Nontrivial composed synchronous
components run correctly through WasmCM.

**Status:** 🟡 API + fixture landed; cross-component canon lift/lower
call materialization deferred. **354 tests passing / 0 failing /
1 ignored** (the ignored test is the end-state assertion for the
composition fixture, un-ignored once the deferred plumbing lands).
Clippy pedantic clean.

---

## What landed

### `crates/wasmcm-runtime` — composition API

- **`ImportedInstance<'a>`** — wraps `&'a mut RuntimeInstance` per
  the M7 shape.
- **`Runtime::instantiate_with_imports(component, imports)`** — new
  entry point. `Runtime::instantiate` now delegates with an empty
  import map. Components with imports and an empty map get
  `RuntimeError::UnsatisfiedImport { name }` (not the old blanket
  `Unsupported`).
- **Nested-component definitions accepted.** `component.components`
  are inert `Arc<Component>` payloads at this stage — no forced
  rejection.
- **Import validation.** Each `component.imports` entry must be
  supplied. Each `ImportedInstance` must expose an export matching
  the import's wire name (checked for func-typed imports today;
  instance/component/value/type imports still `Unsupported`).
  Spurious extra keys in the caller's map surface as `Unsupported`.
- **New `RuntimeError` arms:** `UnsatisfiedImport { name }` and
  `ImportedExportMissing { import_name, export_name }`.
- `RuntimeInstance` gained an `import_satisfactions: Vec<ImportSatisfaction>`
  diary + `satisfied_import_count()` / `satisfied_import_names()`
  accessors.

### `tests/fixtures/13-composition/` — hand-authored composition fixture

Two nested components inside one outer:

- `$producer` — exports `greet: func(name: string) -> string` via
  canon lift with `memory / realloc / post-return`.
- `$consumer` — imports `greet` and exports
  `use-greet: func() -> string` via its own canon lift with the same
  three canon opts. Guest returns `Str("world")` directly (does not
  itself canon-lower and call greet — that isolates M7's
  composition-wiring surface from the still-deferred cross-component
  canon-lower plumbing).
- Outer wires producer's `greet` up (alias export instance), then
  instantiates the consumer with `(with "greet" (func $greet))`, and
  re-exports `use-greet`.

Registered in `tests/differential/src/lib.rs::M4_EXECUTION_FIXTURES`
with a `known_failing` marker that will trip when the deferred
plumbing lands and the composition path starts agreeing with the
oracle.

### `crates/wasmcm-runtime/tests/m7_composition.rs`

- 6 tests covering: nested-def acceptance, unsatisfied-import path,
  successful `instantiate_with_imports` against 01-scalar as a
  source instance, mismatched-export-name path, spurious-extra-
  import path, deferred component-instance instantiation.
- 1 documenting `composition_fixture_currently_rejects_at_component_instance`
  — asserts today's exact `RuntimeError::Unsupported` bind-time
  rejection + fixture shape (2 nested components + 2 component-
  instance entries + 1 re-export).
- 1 `#[ignore]`d `composition_fixture_use_greet_returns_world` —
  the end-state assertion (`Str("world")`,
  `post_return_invocation_count() == 1`, no debt) to be un-ignored
  once the deferred plumbing lands.

---

## Exit criterion

Plan §Milestone 7:

> Nontrivial composed synchronous components run correctly through
> WasmCM.

**Partially discharged.** The composition API + fixture are in
place. The wasmtime oracle runs the fixture end-to-end and returns
`Str("world")` for `use-greet()`. Once the cross-component canon
lift/lower call materialization is wired, un-ignoring the M7
integration test discharges the criterion in full.

---

## Deferred

- **Nested-component instantiation.** `Runtime::instantiate_with_imports`
  currently rejects components with non-empty `component_instances`
  with `Unsupported("component-instance … M7 …")`. The wiring needs
  the host adapter to register a host-provided core func that
  proxies the guest's imported call to the source instance's
  canon-lift path.
- **`Canon::Lower` runtime path.** `resolve_core_func` refuses
  `Origin::Canon` chains; same reason as above — needs the
  dispatcher-callback registration on the host adapter (per the
  Phase-0 `wasmcm:host/core-engine` dispatcher pattern).
- **Non-`CoreInstanceExport` alias resolution for `resolve_core_mem`**
  — same underlying cause.
- **Cross-component `own<T>` transfer + borrow-scope enforcement**
  (deferred from M6 too, waiting on this cross-component invocation
  path).

The remaining work is one focused round: register a host-side
dispatcher callback in the wasmtime-core adapter that consults the
runtime's `ImportSatisfaction` diary and calls the source
instance's exported canon-lift target. Once that lands, both the
M6 cross-component slice and the M7 exit criterion close in a
single pass.

---

## Follow-on

Next milestone: **M8 — Endive execution**. The M7 API surface is
adapter-agnostic (programs against `dyn HostEngine`), so the
Endive adapter can be built + tested against it without further
runtime changes.
