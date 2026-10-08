# Component-Opt Compiler — Swap Readiness Plan

## Context

The new two-level compiler chain (CSIR + CEIR, 11 crates, 107 tests)
compiles end-to-end and the legacy `wasmos-component-opt` crate is
gone. But three load-bearing integrations in the chain are
deliberately shaped as skeletons that return `Unknown` /
`AdapterUnavailable` so callers fall back monotonically rather than
corrupt output. In practice, running the new chain on real workloads
produces **byte-identical pass-through** — safe, but not yet doing
optimization work.

Three gates stand between "chain exists" and "chain can replace the
old one on a live path":

1. **Typed-export invocations** — CP-SAT (`solve-cp-ez`), Z3
   (`check-sat` + unsat core), Binaryen (`optimize`) are instantiated
   through `wasmos-runtime-api` but the actual export calls are
   stubbed.
2. **CLI surface** — `wasmos-componentc` has one subcommand
   (`dump-csir`). The legacy crate shipped ~18. Downstream users who
   drove the old binary have no drop-in yet.
3. **Live consumer** — the new `component-opt` library API has 107
   test callers but zero production callers. Swap confidence requires
   at least one real in-tree consumer pointed at the new chain and
   observed emitting correct output.

This plan sequences those three gates and names what "done" looks
like for each. Everything lands behind the pass-through safety net
`emit_program` already provides, so no step can regress observable
behavior on inputs the chain can't yet handle.

## Scope

**In**:

- Three typed-export wire-up slices (WP-1).
- Four CLI subcommand slices covering the subset of the legacy CLI
  that a real consumer uses on the hot path (WP-2).
- One in-tree consumer migration proving the swap on a live path
  (WP-3).
- Grep-gates + acceptance tests at each slice boundary; no slice is
  "done" until a test demonstrates the roundtrip or the migration.

**Out** (deferred to follow-on arcs):

- The thirteen diagnostic/one-off commands from the old CLI (`cost`,
  `fusion`, `metabolix`, `wat`, `bench`, `diff`, `canonical`,
  `canonical-boundaries`, `graph`, `capabilities`, `roundtrip`,
  `survey`, `content-hash`). The user-visible subset in WP-2
  prioritizes `optimize`, `validate`, `inspect`, `passes` — the
  commands any real caller actually drives.
- The `solve-anytime` / cancellable CP-SAT path (`control` world).
  The hybrid refinement loop in `component-opt::opt::planner::hybrid`
  can be extended to use anytime for better early-stopping once the
  non-anytime path is proven green.
- The incremental Z3 solver path (building `z3-solver` resources and
  warm-starting across refinement iterations). Phase 1 marshals a
  fresh SMT-LIB script per check-sat; incremental solving is a
  separate speedup arc.
- `ortools-graph.wasm` + `ortools-anytime.wasm` as separate adapters.
  The CP-SAT roundtrip uses the merged `ortools-solvers` component.

**Explicitly non-goals**:

- No `wasmtime::*` imports in the new chain — the three roundtrips
  route through `wasmos-runtime-api` + `wasmos-runtime-select` per
  ADR-0029. Grep-gate stays enforced.
- No change to the pass-through safety net — if an export call fails
  or an adapter is missing, `emit_program` must still produce
  byte-identical pass-through on inputs that weren't edited.
- No new CLI binary. All subcommands land under `wasmos-componentc`.

## Work package 1 — wire the three typed-export roundtrips

Each slice turns one skeleton into a real roundtrip, keeps the
monotone fallback intact when the adapter is absent, and adds an
integration test that exercises the typed export against the
on-disk wasm component.

### Slice 1a — CP-SAT via `solve-cp-ez`

**Target**: `crates/component-opt-cpsat-wasmos/src/runtime.rs:63-100`.

Current state: the function instantiates `SelectedRuntime` and
returns `SolveStatus::Unknown`. The marshaled `CpSatProblem` is
discarded.

Approach: use the `ortools:solver@0.1.0`'s `solve-cp-ez` ergonomic
interface (from `~/git/or-tools-wasm/wit/ortools/ortools.wit`). It
takes a record-shaped `cp-problem` and returns a `solution` with a
`status-code` enum. No protobuf serialization needed.

Translation (`CpSatProblem` → `cp-problem`):

```
CpSatProblem                                cp-problem
---                                         ---
n_vars           → vars: list<cp-var>       (lower=0, upper=1 per var — binary)
implies(a,b)     → constraint (-a + b >= 0)
excludes(a,b)    → constraint (a + b <= 1)
exactly_one(S)   → constraint (sum(S) in [1,1])
at_most_one(S)   → constraint (sum(S) in [0,1])
at_least_one(S)  → constraint (sum(S) in [1,|S|])
linear_le(c,b)   → constraint (sum(c) in [-inf, b])
objective_coefs  → objective: list<cp-term> (CP-SAT minimizes)
```

Load-bearing files to add:

- `crates/component-opt-cpsat-wasmos/wit/ortools.wit` — symlink or
  copy of the OR-Tools `solve-ez` subset, pinned.
- `crates/component-opt-cpsat-wasmos/src/wit_bindings.rs` — generated
  via the runtime-api descriptor path (NOT `wasmtime::component::bindgen!`).
  Use `wasmos_runtime_api::descriptor` to mint the typed call per the
  existing pattern in `fc-runtime-wasmtime-v48` or
  `fc-attenuation-host`.
- `crates/component-opt-cpsat-wasmos/src/runtime.rs` — replace the
  `Ok(Unknown)` fallback with: build `cp-problem`, call
  `solve-cp-ez` through the typed export, translate `solution` back
  to `CpSatSolution`.

Acceptance:

- `cargo test -p component-opt-cpsat-wasmos --features wasm-roundtrip`
  passes a new integration test
  `solves_small_cp_problem_against_real_ortools` that:
  - Builds a 3-variable problem with one `exactly_one` constraint
    and a 2-term objective.
  - Reads `~/git/or-tools-wasm/dist/ortools-solvers.wasm` from the
    path env var.
  - Asserts `SolveStatus::Optimal` and `selected.len() == 1`.
  - Tagged `#[ignore]` when the on-disk component is missing, so
    the default build stays green.
- Grep-gate `no_direct_wasmtime_imports` still passes.
- Default build (without `wasm-roundtrip`) continues to return
  `AdapterUnavailable`; existing test
  `default_build_returns_adapter_unavailable` still green.

Risks:

- The ergonomic interface uses binary (0/1) encoding for the
  SAT-style boolean vars we care about, but CP-SAT accepts integer
  vars generally. Document the translation and keep the planner's
  "primary objective" wiring as the single source of truth for
  which coefficient is minimized.
- `ortools-solvers.wasm` imports WASI; `SelectedRuntime` must mint
  the right WASI capabilities. If the WIT world turns out to import
  anything beyond the standard WASI 0.2 stack, carry the gap into
  a follow-on slice rather than growing the solver crate.

### Slice 1b — Z3 via SMT-LIB string path

**Target**: `crates/component-opt-z3-wasmos/src/runtime.rs:118-141`.

Current state: `encode_smt_lib` is complete and deterministic. The
function instantiates `SelectedRuntime`, discards the SMT-LIB
string, returns `Unknown`.

Approach: Z3's `z3-core` WIT (`~/git/z3-wasm/wit/z3-core.wit`)
exposes the raw Z3 C API — invoking it directly requires building
up the context/solver/parser resources manually. The dist tree ships
`z3-cli.component.wasm` alongside `z3-core.component.wasm`. **First
sub-task is a one-day spike** to pick between:

- (a) raw `z3-core` API (`z3-mk-config` → `z3-mk-context` →
  `z3-mk-solver` → `z3-solver-from-string` → `z3-solver-check` →
  `z3-solver-get-unsat-core`). Full control; verbose but mechanical.
- (b) `z3-cli` facade if it exposes a `check-sat(script: string) ->
  check-sat-result` style surface. Minimal translation code, pending
  the facade actually offering that interface.

Pick whichever is simpler. If `z3-cli` is just a wasi-cli reactor
(stdin/stdout SMT-LIB), (a) wins because wiring wasi-cli stdin/stdout
through `SelectedRuntime` is heavier than the raw API resource dance.

Load-bearing files to add:

- `crates/component-opt-z3-wasmos/wit/z3-core.wit` — subset of the
  Z3 WIT needed for the chosen path.
- `crates/component-opt-z3-wasmos/src/wit_bindings.rs` — descriptor
  path through `wasmos_runtime_api`.
- `crates/component-opt-z3-wasmos/src/runtime.rs` — fill in the real
  `check_sat_with_core` body. Parse the unsat core (list of named
  `:named` tags like `a0`, `a1`) back into the assertion-index
  `Vec<usize>` the hybrid planner expects.

Acceptance:

- `cargo test -p component-opt-z3-wasmos --features wasm-roundtrip`
  passes two new tests:
  - `sat_formula_returns_sat` — a tautology-shaped assertion set.
  - `unsat_formula_returns_minimal_core` — a deliberate
    contradiction (two conflicting `AuthoritySubset` asserts), core
    comes back with the two offending indices.
  Both `#[ignore]`'d when `~/git/z3-wasm/dist/z3-*.component.wasm`
  is absent.
- Default build (without `wasm-roundtrip`) continues to return
  `AdapterUnavailable`; existing
  `adapter_unavailable_on_default_build` still green.
- Grep-gate `no_direct_wasmtime_imports` still passes.

Risks:

- Z3 context resources are opaque pointers freed by dtors — leaks
  are visible as OOMs over long sessions. First slice can get away
  with "one context per `check_sat_with_core` call"; a later
  incremental slice reuses the solver across refinement iterations.
- SMT-LIB `:named` syntax: must be enabled in the solver via
  `(set-option :produce-unsat-cores true)` on the SMT-LIB script.
  `encode_smt_lib` currently doesn't emit that — add it in the same
  slice.

### Slice 1c — Binaryen `optimize` typed export

**Target**: `crates/component-core-opt/src/runtime.rs:52-77`.

Current state: `optimize_core_modules` walks the binary components,
counts eligible core modules, calls `touch_root()`, returns the
count. The actual Binaryen roundtrip (extract core → optimize →
replace core) is a comment-shaped placeholder.

Approach: the embed crate ships Binaryen's wasm-component bytes as
`BYTES`. The component's WIT is at
`crates/wasmos-binaryen-component-embed/wit/binaryen.wit` — read it
first to confirm the export shape. Expected shape from the old
pairing test: `optimize(core-module-bytes: list<u8>, options:
options) -> result<list<u8>, string>`.

The core-module extraction + replacement operation already has
infrastructure: a `Program`'s `BinaryComponents` arena holds the raw
bytes keyed by `BinaryComponentId`, and `component-middle`'s
decoder knows which bytes are the embedded core module. Expose a
`replace_core_module(program, bid, new_bytes)` method on `Program`
and use it.

Load-bearing files to touch:

- `crates/component-core-opt/wit/binaryen.wit` — subset the
  descriptor path needs.
- `crates/component-core-opt/src/wit_bindings.rs` — descriptor-pathed
  typed export call.
- `crates/component-core-opt/src/runtime.rs` — replace the comment
  placeholder with: for each binary component with an eligible
  embedded core module, extract bytes, call `optimize`, replace in
  place, bump the edited counter.
- `crates/component-ir/src/program.rs` — add
  `replace_core_module(bid, bytes)` helper if not present.

Acceptance:

- `cargo test -p component-core-opt --features runtime` passes a
  new `optimizes_a_real_core_module` integration test that:
  - Loads a known in-tree binary component (e.g.
    `tests/e2e-fixtures/inner-noop.component.wasm` — small, has a
    core module).
  - Runs `optimize_core_modules` with `BinaryenOptions { level: 2,
    shrink: false }`.
  - Asserts the returned count equals 1, `program.is_edited()`
    returns true, and the resulting program re-encodes to a valid
    component (wasmparser `Validator`).
- Pass-through safety net check: an input without any core modules
  passes through byte-identically.
- Grep-gate `no_direct_wasmtime_imports` still passes.

Risks:

- Binaryen's wasm component is large (`BYTES` is tens of MB).
  Instantiation cost matters — bench the first-call overhead
  separately. If it's prohibitive, cache the `SelectedRuntime`
  instance across calls within one `optimize_core_modules`
  invocation.
- Core-module extraction must know where the embedded module lives
  in the component bytes. `component-middle`'s binary decoder
  already tracks that range (per the Phase 2 roadmap); verify
  before writing the extraction helper.

## Work package 2 — grow `wasmos-componentc` to the hot-path CLI subset

The legacy CLI had ~18 subcommands. In practice, three or four
commands cover 95% of calls that any build script or CI pipeline
actually makes:

| Priority | Subcommand | Old crate shape | New-chain shape |
|---|---|---|---|
| P0 | `optimize <in> [-o <out>] [-O<n>] [--Os]` | `cmd_optimize` | `component_opt::pipeline::Pipeline::run_bytes(input, opts)` |
| P0 | `validate <in>` | `cmd_validate` | `wasmparser::Validator` + CSIR verify |
| P1 | `inspect <in> [--format=…]` | `cmd_inspect` | `component_ir::print::print(&program, PrintOptions { origins })` |
| P1 | `passes` | `cmd_passes` | iterate `component_opt::pipeline::default_pipeline()` and print names |

Lower-priority commands (`cost`, `fusion`, `metabolix`, `wat`,
`bench`, `diff`, `canonical`, `canonical-boundaries`, `graph`,
`capabilities`, `roundtrip`, `survey`, `content-hash`) are explicitly
deferred to a follow-on arc.

### Slice 2a — `optimize` subcommand

**Target**: `crates/wasmos-componentc/src/main.rs`.

Add a `Optimize { input, output, level, shrink }` variant to the
clap subcommand enum. Dispatch to a new
`component_opt::pipeline::run_bytes(input_bytes, OptLevel, options)`
helper that returns the optimized bytes. Write to `output` or stdout.

Load-bearing files:

- `crates/wasmos-componentc/src/main.rs` — add the variant.
- `crates/component-opt/src/pipeline.rs` — add the `run_bytes`
  convenience entry (the pipeline struct already exists; this is a
  one-screen glue function).
- `crates/wasmos-componentc/tests/optimize_smoke.rs` — new file.

Acceptance:

- `wasmos-componentc optimize tests/e2e-fixtures/inner-noop.component.wasm -O2`
  produces bytes that pass `wasmparser::Validator`.
- With no edits applied (either because the input is already
  minimal or because every pass is a no-op on this input), output
  is byte-identical to input — the pass-through safety net.
- Exit code non-zero on front-end error; stderr carries the
  `Origin` context.

### Slice 2b — `validate` subcommand

**Target**: `crates/wasmos-componentc/src/main.rs`.

Add `Validate { input }`. Dispatch to:

1. `component_frontend::decode_component(bytes)`.
2. `component_ir::verify::verify(&program)`.
3. `wasmparser::Validator::new_with_features(…).validate_all(bytes)`.

Any failure prints the `Origin` or `wasmparser::BinaryReaderError`
context and exits non-zero. Successful validation prints
`ok: <path>` on stdout.

Acceptance:

- `wasmos-componentc validate` on every acceptance-corpus fixture
  exits 0.
- A hand-crafted invalid component (truncate the last byte) exits
  non-zero with a `wasmparser` error line.

### Slice 2c — `inspect` subcommand

**Target**: `crates/wasmos-componentc/src/main.rs`.

Add `Inspect { input, format: InspectFormat }` with `InspectFormat ::
{ Csir, Json }`. `Csir` reuses the existing `dump-csir` printer
(with `--origins` flag already in place). `Json` serializes the
`Program` via a new `component_ir::print::to_json(&program)` helper
built on `serde` — deterministic ordering, no HashMap iteration.

Load-bearing files:

- `crates/wasmos-componentc/src/main.rs`.
- `crates/component-ir/src/print.rs` — add JSON serialization behind
  a `serde` feature flag.

Acceptance:

- `wasmos-componentc inspect <corpus-fixture> --format=csir` matches
  the existing dump-csir snapshot.
- `wasmos-componentc inspect <corpus-fixture> --format=json | jq .`
  parses as valid JSON; byte-for-byte deterministic across repeated
  runs.

### Slice 2d — `passes` subcommand

**Target**: `crates/wasmos-componentc/src/main.rs`.

Add `Passes { level }`. For the given `-O` level (default `-O2`),
iterate the registered passes in `default_pipeline(level)`, print
each pass's name + one-line description. No input argument needed.

Load-bearing files:

- `crates/wasmos-componentc/src/main.rs`.
- `crates/component-opt/src/pipeline.rs` — add a `name()` + `doc()`
  method on the `Pass` trait and populate it for each pass.

Acceptance:

- `wasmos-componentc passes -O3` prints at least the expected names
  (`alias-canonicalize`, `dead-component`, `dead-port`,
  `trivial-adapter-elim`, `canonical-boundary-elision`, etc.) in a
  deterministic order.

## Work package 3 — one live consumer swap

Pick ONE in-tree build pipeline that would have called
`wasmos-component-opt` before and point it at the new chain. Three
candidates, scored by swap value and swap cost:

| Candidate | Value | Cost | Pick |
|---|---|---|---|
| `wasmos-binaryen-component-embed` round-trip test (currently `pairing.rs.disabled`) | Low — purely a test harness | Low — just re-enable with new API | Skip; too narrow |
| An end-to-end composition recipe under `components/compositions/` | Medium — exercises real workloads | Medium — needs build-time integration | Skip; wasmos-compose is still the chosen composer per user correction, not component-opt |
| `wasmmachine` daemon's reconciler, when it realizes a workload component | **High — proves optimize-at-realize-time** | Medium — needs a hook in the realize path | **Pick** |

### Slice 3 — wasmmachine reconciler calls `component_opt::pipeline`

The `wasmmachine` reconciler already materializes workload components
into durable storage (per `wasmmachine/src/main.rs:683` and
`provision.rs`). Add an `optimize_component` step between "component
bytes are known" and "durable storage write" that:

1. Calls `component_opt::pipeline::run_bytes(bytes, OptLevel::O2,
   default_opts())`.
2. On success → write optimized bytes.
3. On any error → fall back to original bytes (pass-through), log a
   `warn!` with the error.

Observable property: the daemon continues to realize every workload
it realized before, byte-for-byte identical on inputs the chain
can't yet improve, and smaller on inputs where WP-1 integrations
produce real optimization.

Load-bearing files:

- `wasmmachine/Cargo.toml` — add `component-opt` dep.
- `wasmmachine/src/main.rs` — add an `optimize_component` helper and
  call it in the realize path.
- `wasmmachine/tests/reconcile_optimize.rs` — new file. Build a
  tiny fixture, run the reconciler, assert the stored bytes validate
  and (where expected) differ from the input.

Acceptance:

- `cargo test -p wasmmachine` passes.
- `wasmmachine run` on an existing durable spec realizes the same
  workloads it realized before (snapshot comparison on durable
  state).
- A log line `optimize_component: input=<n> output=<m> delta=<-k>`
  appears for each realized component, with `delta <= 0` always.

Risks:

- Reconciler is a user-facing durable path. If optimization has a
  bug, workloads could stop realizing. The fallback-on-error branch
  is non-negotiable — gate it with a test that forces a planner
  error and asserts the daemon still writes the input bytes.
- Startup latency: optimization on first realize adds wall-time.
  Measure the delta on a representative workload; if it exceeds a
  reasonable threshold (say, 2x the current realize time), gate the
  call behind `WASMOS_MACHINE_OPTIMIZE=1` for the first slice.

## Verification / acceptance

The campaign is done when, in order:

1. All three WP-1 integration tests pass with real adapter
   components on disk; grep-gate stays green; default builds (no
   feature) still return `AdapterUnavailable` and produce
   byte-identical pass-through.
2. All four WP-2 subcommands work on the full acceptance corpus:
   `optimize` emits valid components, `validate` matches
   `wasmparser::Validator` for every fixture, `inspect` is
   deterministic, `passes` enumerates the registered set.
3. The wasmmachine reconciler slice is landed, its tests pass, and
   `wasmmachine run` on an existing durable spec produces either
   byte-identical or strictly-smaller output per workload with
   zero regressions.
4. Full workspace build + test (`cargo build --workspace` +
   `cargo test --workspace`) is green.
5. `grep -R 'wasmtime::' crates/component-opt-cpsat-wasmos/
   crates/component-opt-z3-wasmos/ crates/component-core-opt/
   crates/wasmos-componentc/` returns nothing except comments and
   grep-gate helpers.

## Deferred to follow-on arcs (explicit)

- `solve-anytime` CP-SAT integration + the hybrid planner using
  anytime for better early-stopping.
- Incremental Z3 solver sessions (reusing `z3-solver` resources
  across refinement iterations).
- The thirteen diagnostic CLI commands (`cost`, `fusion`,
  `metabolix`, `wat`, `bench`, `diff`, `canonical`,
  `canonical-boundaries`, `graph`, `capabilities`, `roundtrip`,
  `survey`, `content-hash`).
- `ortools-graph.wasm` as a separately-selectable adapter for the
  graph interface (useful for authority-graph analyses in
  `wasmos-component`).
- A second live-consumer swap after wasmmachine proves the model.
- Running the real wasm optimization step on `cargo-component` /
  Fiji build pipelines, which will need per-pipeline integration
  work and is best driven after wasmmachine demonstrates stability.
