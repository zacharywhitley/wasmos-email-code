# Component-Opt — Remaining Work (II)

**Status:** Second-pass follow-on. Supersedes nothing in `component-opt-remaining.md`; picks up where it stopped.
**Trigger:** All 11 items from `component-opt-remaining.md` are implemented, but each shipped with a documented tail — the Rust-side is complete, the runtime roundtrip or encoder-section lowering is the follow-on. This document enumerates and sequences that tail.
**Scope:** solver runtime wire-up, encoder completeness, migration physical removal, deferred crate, cleanup.
**Non-goals:** no new IR levels, no new passes, no new WIT or WAC syntax, no new workspace deps beyond what's already pinned.

---

## 0. Guiding principles (unchanged)

Same as `component-opt-roadmap.md` §1 and `component-opt-remaining.md` §0:

1. No `wasmos-component-opt` modification until §4 of the migration doc gates open.
2. No direct `wasmtime::*` imports in any crate on the new chain. Grep gates already enforce this on `component-backend/tests/differential_oracle.rs`; extend to the two solver-adapter crates in this campaign.
3. No direct `wac-parser` imports in `component-compose`. Already gated.
4. Deterministic everywhere.
5. Pass-through emission remains the default for `!is_edited()` programs. The encoder path never regresses byte-identity on unoptimized inputs.
6. Fallback is monotonic: whenever a new encoder path can't yet handle a fixture, the safety-net routes to pass-through rather than emitting invalid bytes.
7. Authority never widens.

---

## 1. The ten items

Grouped. Each item: **Why / What / Where / Acceptance / Effort / Dependencies.**

---

### Group A — Solver runtime wire-up (items 1–3)

The two solver-adapter crates ship with full Rust-side marshaling and are compile-tested. The missing piece on each is the actual wasm-component roundtrip through `wasmos-runtime-api`.

#### Item 1 — CP-SAT wasm roundtrip

**Why.** `component-opt-cpsat-wasmos::CpSatMarshalPlanner::plan` currently returns `Fallback { reason: "or-tools-wasm-component-not-wired" }`. The marshaling is correct — unit-tested in-process — but no actual solve happens; the composing `component_opt::opt::planner::cpsat::CpSatPlanner` degrades to greedy on every call.

**What to build.**
- Add `wasmos-runtime-api` + `wasmos-runtime-select` as deps on `component-opt-cpsat-wasmos` (not optional — this is where the adapter actually runs).
- `component-opt-cpsat-wasmos/src/runtime.rs`:
  - `pub fn solve_via_wasm(problem: &CpSatProblem, timeout_ms: u64) -> Result<CpSatSolution, SolverError>`.
  - Load component bytes from `WASMOS_ORTOOLS_WASM_PATH` (default: `~/git/or-tools-wasm/dist/or-tools.component.wasm`), content-address-cached.
  - Call `SelectedRuntime::instantiate` + the component's `solve(problem) -> solution` export (WIT contract per `~/git/or-tools-wasm/wit/`).
  - Deserialize the solution → `CpSatSolution { selected: Vec<usize>, status: {OPTIMAL, FEASIBLE, UNKNOWN, INFEASIBLE, MODEL_INVALID} }`.
- Update `CpSatMarshalPlanner::plan`:
  - Marshal → `solve_via_wasm`.
  - On OPTIMAL/FEASIBLE: translate `selected` indices to `CandidateId`s, build `OptimizationPlan` with `SolverIdentity::CpSat`.
  - On UNKNOWN/INFEASIBLE/missing-component: return `Fallback` (preserving today's safety-net behavior).

**Where it lands.** `crates/component-opt-cpsat-wasmos/src/runtime.rs` + Cargo.toml edit.

**Acceptance.**
- A new `tests/wasm_roundtrip.rs` in `component-opt-cpsat-wasmos`:
  - Skip if the OR-Tools wasm component isn't on disk (CI without the sibling checkout stays green).
  - Build the §51 acceptance fixture OIR, invoke `CpSatMarshalPlanner`, assert the returned plan matches the brute-force oracle on primary objective.
- `grep -R 'wasmtime::' crates/component-opt-cpsat-wasmos/` returns nothing (grep gate).
- Determinism: two runs on the same OIR → byte-identical plan.

**Effort band.** M. ~400 lines of runtime wiring + the WIT shape marshaling.

**Dependencies.** `~/git/or-tools-wasm/` built and installed. See `reference_or_tools_wasm_location` memory for the sibling-checkout layout.

---

#### Item 2 — Z3 wasm roundtrip

**Why.** `component-opt-z3-wasmos::Z3SemanticChecker::check` returns `Valid` for every structurally-consistent plan. The encoding is correct — the Rust `Vec<Assertion>` builds the right SMT shape — but there's no actual SAT decision. A plan that widens authority can slip through.

**What to build.**
- Add `wasmos-runtime-api` + `wasmos-runtime-select` as deps on `component-opt-z3-wasmos`.
- `component-opt-z3-wasmos/src/runtime.rs`:
  - `pub fn check_sat(assertions: &[Assertion], timeout_ms: u64) -> Result<SatResult, SolverError>`.
  - `pub fn check_sat_with_core(assertions: &[Assertion], timeout_ms: u64) -> Result<SatResultWithCore, SolverError>` — returns the unsat-core subset of assertion indices.
  - Load component bytes from `WASMOS_Z3_WASM_PATH` (default: `~/git/z3-wasm/dist/z3.component.wasm`), content-address-cached.
  - Mirrors FC-0032's `security-model-verifier-z3-wasmos` pattern — but that crate doesn't exist in-tree, so this is the first in-tree Z3 adapter. The pattern is documented in `reference_z3_wasm_location`.
- Update `Z3SemanticChecker::check`:
  - Encode plan → `check_sat_with_core`.
  - On SAT: return `Valid`.
  - On UNSAT: return `Invalid { reason: "core: {ids}" }` with the unsat-core.
  - On UNKNOWN/missing-component: return `Unknown { reason }`.

**Where it lands.** `crates/component-opt-z3-wasmos/src/runtime.rs` + Cargo.toml edit.

**Acceptance.**
- A new `tests/wasm_sat.rs` in `component-opt-z3-wasmos`:
  - Skip if the Z3 wasm component isn't on disk.
  - Build a plan whose composed `AuthorityEffect` widens authority (hand-constructed). Assert `check` returns `Invalid` with a non-empty core.
  - Build a preserving plan. Assert `Valid`.
- `grep -R 'wasmtime::' crates/component-opt-z3-wasmos/` returns nothing.
- Unsat-core minimality: the returned core is ≤ 3 assertions when the fixture's actual conflict is 2 assertions deep.

**Effort band.** M. ~400 lines of runtime wiring + SMT-LIB string construction.

**Dependencies.** `~/git/z3-wasm/` built and installed. See `reference_z3_wasm_location`.

---

#### Item 3 — Hybrid refinement loop

**Why.** Solver-planning §19–§20 says: CP-SAT proposes → Z3 validates → unsat-core → CP-SAT blocking clause → replan. Today `component_opt::opt::planner` has `greedy.rs`, `cpsat.rs` (skeleton), `semantic.rs` (AcceptAllChecker). No `hybrid.rs` — the loop isn't written.

**What to build.**
- `component_opt/src/opt/planner/hybrid.rs`:
  - `pub struct HybridPlanner<P: OptimizationPlanner, C: SemanticChecker> { planner: P, checker: C, max_refinements: usize }`.
  - `impl OptimizationPlanner for HybridPlanner`:
    - Loop: `plan = planner.plan(…)?` → `checker.check(&model, &plan)` → on `Valid`: return `plan`; on `Invalid { reason }`: parse the unsat core into a `Constraint::AtMostOne(core_vars)` blocking clause, extend the model, re-plan; on `Unknown`: fallback.
    - Stop at `max_refinements`; return `PlanningError::RefinementLimit`.
- Wire `component-opt-cpsat-wasmos::CpSatMarshalPlanner` + `component-opt-z3-wasmos::Z3SemanticChecker` as the default hybrid composition.

**Where it lands.** `crates/component-opt/src/opt/planner/hybrid.rs`.

**Acceptance.**
- Extended §51 acceptance fixture: five candidates A/B/C/D/E where E widens authority. Hybrid rejects E via Z3 (item 2), learns `AtMostOne(E)`, CP-SAT (item 1) replans without E, final plan is authority-safe + beats greedy by the primary objective.
- Refinement count bounded: the loop terminates within 3 refinements on the §51 fixture.
- Determinism: two runs → same final plan.

**Effort band.** S–M. ~300 lines but gated on items 1 + 2.

**Dependencies.** Items 1 + 2.

---

### Group B — Encoder completeness (items 4–7)

Item 11 (encoder) landed with a pass-through safety-net. The encoder covers types + imports + exports + nested-binary passthrough. Four additional sections remain before optimizations reach bytes for complex corpus fixtures.

#### Item 4 — Encoder: canonical function section

**Why.** CSIR `Function.canonical_abi: Option<CanonicalOptions>` is populated by the binary front-end but currently discarded by the encoder. Any Phase 5 rewrite that depends on canonical ABI options (lift/lower round-trip elim, scalar forwarding, adapter fusion) can mutate CSIR but the mutation never appears in the emitted bytes because the function entity itself can't be re-emitted.

**What to build.**
- `component-backend/src/encode/canonical.rs`:
  - Emit a `wasm_encoder::CanonicalFunctionSection` from each CSIR `Function` that carries `canonical_abi`.
  - `Lift` for exports: the lifted func-type comes from the type section (item references the type-remap table from `encode::types`); the core func it wraps references the parent component's core-module index space.
  - `Lower` for imports: the symmetric shape.
  - Options: string-encoding, memory, realloc, post-return, callback, is-async, gc, core-type.

**Where it lands.** `component-backend/src/encode/canonical.rs` + wired into `component.rs::encode_component`.

**Acceptance.**
- A fixture whose `-O2` run flips a `canonical-abi.string_encoding` from utf8 to utf16 round-trips: emit → validate → re-decode → read the new encoding back on the function. The re-decoded CSIR fingerprint reflects the change.
- The Phase 1 corpus's `inner-01-scalar` fixture, which has a canonical-ABI section the pass-through currently handles, continues to pass through byte-identically on `!is_edited()`.
- A newly-synthetic (never pass-through) program with canonical ABI options encodes bytes that validate.

**Effort band.** M. ~400 lines of encoding + corpus coverage.

**Dependencies.** None directly; strengthens items 1–3's observable value.

---

#### Item 5 — Encoder: instance section

**Why.** CSIR `Instance` entries (producer-side ComponentInstance::{Instantiate, FromExports}) aren't emitted. Composition can produce new instances via `component-compose` or via `TrivialAdapterElim`'s splicing, but the resulting instance arena never reaches bytes.

**What to build.**
- `component-backend/src/encode/instances.rs`:
  - Emit `wasm_encoder::ComponentInstanceSection`.
  - For each CSIR `Instance { component, bindings, exports, name }`:
    - `ComponentInstance::Instantiate { component_index, args }` when `bindings` is non-empty; map each `Binding.import_port` + `BindingSource` to an `InstantiationArg`.
    - `ComponentInstance::FromExports { exports }` when `bindings` is empty but `exports` is populated; map `InstanceExport` back to the right `ComponentExportKind`.
- Keep nested-binary passthrough for binary components whose own CSIR wasn't edited (preserves the `is_edited` optimization).

**Where it lands.** `component-backend/src/encode/instances.rs` + wired into `component.rs::encode_component`.

**Acceptance.**
- A composition built via `component-compose::ComposeBuilder` (two Phase 1 fixtures + one connection) emits bytes that validate.
- The composition's connections round-trip: emit → decode → verify finds the same `Connection` edge the compose produced.
- The `inner-noop → inner-01-scalar` compose fixture (from `tests/compose_fixtures.rs`) emits bytes that re-decode to a CSIR whose root has two nested components.

**Effort band.** M. ~400 lines.

**Dependencies.** Item 4 (canonical functions must emit before an instance that uses them can resolve its args).

---

#### Item 6 — Encoder: alias section

**Why.** The Phase 1 decoder collapses alias chains during decode (per §19 of the original architecture) — alias provenance survives only in `Origin` metadata. The encoder needs to re-synthesize the alias chain so outer-scope references (`alias export A.foo as foo`) in the emitted bytes match what nested components expect.

**What to build.**
- `component-backend/src/encode/aliases.rs`:
  - Walk every `Instance.exports` and every nested-component's imports.
  - For each cross-scope reference that must appear in the emitted bytes (nested component imports an entity from an outer-scope instance), emit a `wasm_encoder::ComponentAliasSection` entry: `instance-export`, `outer`, or `core-instance-export` as appropriate.
  - Pre-compute the alias section before the type / import / instance sections so the type-remap table can reference aliased types.

**Where it lands.** `component-backend/src/encode/aliases.rs` + wired into `component.rs::encode_component` **before** types.

**Acceptance.**
- `composed_nested_cm.wasm` fixture, after a trivial edit that marks `is_edited`, emits bytes whose alias section round-trips: emit → decode → verify sees the same nested-component import topology.
- `A1-multi-inst-nested.wasm`, after `-O2 --verify-each`, emits bytes that validate (currently falls back to pass-through via the safety net).

**Effort band.** M. ~500 lines — alias scoping is the hardest encoder item.

**Dependencies.** Item 5 (instances must emit for their aliases to resolve).

---

#### Item 7 — Encoder: component-type-section declarations

**Why.** CSIR represents instance-type / component-type imports as `Type::Alias(leaf)` fallbacks today (per the Phase 1 scope note in the original architecture — item was deferred). To emit a component whose world types are describable to downstream tooling, the encoder needs the full `ComponentType::Component(ComponentType)` + `ComponentType::Instance(InstanceType)` declaration shapes.

**What to build.**
- `component-backend/src/encode/component_types.rs`:
  - For each CSIR type entry whose `Origin.original_name` hints at an instance-type or component-type (added by the front-end's Phase 11 fallback path), emit the right declaration shape.
  - Follow the deferred structural work from the original roadmap §Known-limitations (lines noting "Instance-type and component-type declarations lower to a type-alias leaf rather than a precise structural encoding — later phases will carry the full declaration shape").

**Where it lands.** `component-backend/src/encode/component_types.rs`.

**Acceptance.**
- A hand-built CSIR representing a world that imports an interface emits a component whose `wasmparser::ComponentImportSection` iteration finds the right interface shape (not a flat type-alias).
- `zerofs-wasm.component.wasm`, after `-O2`, emits bytes that validate — the current fallback-to-passthrough path is lifted because the encoder now covers zerofs's full feature set.

**Effort band.** L. ~700 lines — this is the long tail. Requires lifting the Phase 1 front-end's component-type fallback at the same time (small symmetric change in `component-frontend::binary::types`).

**Dependencies.** Items 4–6. This item closes the "wasm-encoder path never produces invalid bytes" invariant: once lands, the safety-net in `emit::emit_program` can be downgraded from "fall back on validate failure" to "assert on validate failure" because every edited program's encoder output validates.

---

### Group C — Migration completion (item 8)

#### Item 8 — Physical removal of `wasmos-component-opt`

**Why.** Migration doc §Slice 18.4 is still open. The parity floor is met, the deprecation note is posted, but the crate still exists. The sole real downstream dev-dep (`wasmos-binaryen-component-embed`'s binaryen-component integration tests) hasn't migrated.

**What to build.**
- Depending on how item 9 resolves:
  - **Path A** (item 9 lands first): migrate `wasmos-binaryen-component-embed/tests/*` to depend on the new `component-core-opt` crate; `rm -rf crates/wasmos-component-opt`.
  - **Path B** (item 9 doesn't land, Binaryen remains out of scope): file an issue tracking the `wasmos-binaryen-component-embed` holdout; leave `wasmos-component-opt` alive solely to serve that one dev-dep use-case; mark its public surface `#[deprecated]` at the item level so new consumers see the warning.
- Either path: workspace manifest edits are a no-op (the `crates/*` glob picks up removals; no explicit entries to delete).
- Deprecation window honored: migration doc §4 says one release cycle minimum. If the release-cycle timer hasn't fired yet, this item blocks on that gate, not on code.

**Where it lands.** Workspace removal + at most one Cargo.toml edit on the downstream dev-dep.

**Acceptance.**
- `grep -lR 'wasmos-component-opt' crates/ runtime/ examples/ --include=Cargo.toml` returns nothing OR returns only the Path-B exception.
- `cargo test --workspace` is green under the chosen path.
- Migration doc §4 timer check noted in commit message.

**Effort band.** S. Mechanical.

**Dependencies.** Item 9 (for Path A) or a scheduling decision (for Path B).

---

### Group D — `component-core-opt` crate (item 9)

Firm deliverable in this campaign. Blocks Item 8 Path A.

#### Item 9 — `component-core-opt` crate for Binaryen integration

**Why.** Migration doc §2 names Binaryen core-module optimization as "deliberate — moved to a future `component-core-opt` crate". The sole real downstream dev-dep on the legacy `wasmos-component-opt` crate (`wasmos-binaryen-component-embed`'s integration tests) migrates to this new crate. Without this item, Item 8 Path A — physical removal of the legacy crate — cannot execute. Core-wasm instruction-level optimization stays non-goal for the main chain per roadmap §16; `component-core-opt` is the dedicated home.

**What to build.**
- `crates/component-core-opt/`:
  - `Cargo.toml` with `component-ir`, `component-backend`, `wasmos-binaryen-component-embed` as deps.
  - `src/lib.rs` with `pub fn optimize_core_modules(program: &mut Program, opts: BinaryenOptions)`:
    - Walk every nested component whose `ComponentImplementation::Binary(bid)` points at a binary that embeds a core module.
    - For each embedded core module, invoke the Binaryen wasm component (via the already-shipped `wasmos-binaryen-component-embed::BYTES` + `wasmos-runtime-api::Runtime` — **no direct wasmtime**).
    - Replace the core module's bytes within the binary; mark the program edited.
  - A `BinaryenPass` implementing `component_opt::Pass` so the pipeline can enable it at `-O2` / `-O3` behind a feature flag.
- Downstream migration: `wasmos-binaryen-component-embed`'s integration tests swap `wasmos-component-opt` for `component-core-opt`.

**Where it lands.** New `crates/component-core-opt/` + edits to `wasmos-binaryen-component-embed`'s dev-deps.

**Acceptance.**
- A corpus fixture with an embedded core module optimizes measurably smaller after `component-core-opt`'s pass runs.
- `grep -R 'wasmtime::' crates/component-core-opt/` returns nothing.
- Round-trip: optimized bytes validate + re-decode cleanly.

**Effort band.** M–L. ~600 lines + fixture coverage.

**Dependencies.** None blocking at the code level. Firm prerequisite of Item 8 Path A — Item 8's removal of the legacy crate cannot execute until `wasmos-binaryen-component-embed`'s dev-deps retarget to `component-core-opt`.

---

### Group E — Warning cleanup (item 10)

Firm deliverable. A clean build is a correctness signal; regressions here flag refactor accidents.

#### Item 10 — Warning cleanup + lint pin

**Why.** `cargo check` on the new chain prints ~20 unused-import / unused-mut warnings, mostly in `component-backend/src/encode/types.rs` (`let mut defined` where `defined` is consumed by chained calls that don't require `mut`) and a handful in `component-ir/src/gc.rs` (imports kept for discoverability). Without a workspace-level lint pin, future slices accumulate silent warnings; with one, CI catches drift. Both pieces land together.

**What to build.**
- `cargo fix --lib -p component-ir --allow-dirty`
- `cargo fix --lib -p component-backend --allow-dirty`
- Hand-remove dead-code tag helpers that only existed to silence older warnings and are no longer load-bearing.
- Add a workspace-level `[workspace.lints.rust]` entry pinning `unused` to `warn` so regressions show in CI.

**Where it lands.** Mechanical edits across new-chain crates + root Cargo.toml.

**Acceptance.**
- `cargo check --workspace 2>&1 | grep "^warning" | wc -l` under 10 (today it's over 20 on the new chain).
- No `#[allow(dead_code)]` tags remain whose underlying item has a legitimate consumer elsewhere.

**Effort band.** S. ~30 minutes mechanical for the sweep + 10 lines of Cargo.toml for the lint pin.

**Dependencies.** None at the code level. Must be re-run as the final step of the campaign so it covers any warnings introduced by items 1–9.

---

## 2. Sequencing

Every item in this plan is a firm deliverable. Nothing here is opportunistic.

```
Group A — solver runtime
    Item 1 (CP-SAT roundtrip)  ─┐
    Item 2 (Z3 roundtrip)      ─┼─► Item 3 (Hybrid loop)
                                │
Group B — encoder completeness
    Item 4 (canonical func)    ─► Item 5 (instances) ─► Item 6 (aliases) ─► Item 7 (component types)
                                                                                  │
                                                                                  ▼
Group D — new crate (prerequisite for Group C Path A)
    Item 9 (component-core-opt)
                                                                                  │
                                                                                  ▼
Group C — migration
                                                                            Item 8 (removal)

Group E — cleanup (concurrent with any of the above; must be green at end)
    Item 10 (warnings)
```

**Milestone bands:**

- **MA — Solver live** (items 1 + 2 + 3). First solver-planned optimization reaches production.
- **MB — Encoder covers the Phase 1 corpus** (items 4 + 5 + 6 + 7). `cmp input.wasm optimized.wasm` differs on every corpus fixture that `-O2` has rewrites for.
- **MD — Binaryen integration under the new chain** (item 9). The one real downstream dev-dep on `wasmos-component-opt` has a new-chain target to migrate to.
- **MC — Legacy retired** (item 8). `wasmos-component-opt` crate removed; `grep -R 'wasmos-component-opt' crates/` returns nothing.
- **ME — Clean build** (item 10). Workspace warning count ≤ 10, `[workspace.lints.rust] unused = "warn"` pinned.

Critical path: items 1 and 4 start in parallel. The whole campaign closes when all 10 items are green.

---

## 3. Workspace manifest edits required

Zero new workspace deps. Everything hangs off path deps or existing pins.

Items 1 + 2 add `wasmos-runtime-api` + `wasmos-runtime-select` to the two solver-adapter crates (both already in the workspace at `runtime/api` and `runtime/selector`).

Item 9 adds a new crate under `crates/component-core-opt/`; the glob picks it up.

---

## 4. Acceptance for the whole follow-on-II campaign

The campaign is done when **every** condition below holds:

1. `cargo test --workspace --features runtime-oracle,smith-fuzz` is green.
2. `wasmos-componentc optimize X --opt-level O3 -o Y` AND `cmp X Y` differs for every Phase 1 corpus fixture where `-O3` has rewrites to apply.
3. The hybrid solver's §51 acceptance fixture (extended with authority-widening candidate E) demonstrates Z3 rejection + CP-SAT replan + authority-safe final plan.
4. **Item 9 delivered:** `cargo check -p component-core-opt` is green; a corpus fixture with an embedded core module runs through `component-core-opt`'s Binaryen pass and emits bytes that validate; `wasmos-binaryen-component-embed`'s integration tests pass against `component-core-opt`.
5. `grep -R 'wasmtime::' crates/component-opt-cpsat-wasmos/ crates/component-opt-z3-wasmos/ crates/component-core-opt/` returns nothing.
6. **Item 8 delivered:** `grep -lR 'wasmos-component-opt' crates/ runtime/ examples/ --include=Cargo.toml` returns nothing; `crates/wasmos-component-opt/` directory does not exist; `cargo test --workspace` green.
7. **Item 10 delivered:** `cargo check --workspace 2>&1 | grep "^warning" | wc -l` returns a number ≤ 10; `[workspace.lints.rust]` entry pins `unused = "warn"` so regressions show in CI; no stale `#[allow(dead_code)]` tags remain on items with no live consumer.

---

## 5. Risk register

| Risk | Mitigation |
|---|---|
| Items 1+2 OR-Tools / Z3 wasm components change their WIT contract between build and consumption | Content-address the component bytes in each adapter; mismatch fails loudly. Mirror FC-0032's handling. |
| Item 4+5+6+7 encoder paths produce bytes that validate but behave differently | The Phase 11 safety-net (fall back to pass-through on `!validate_all`) catches invalid bytes; the differential oracle (item 1 of the previous follow-on) catches semantic divergence. Both already live. |
| Hybrid loop (item 3) runs more refinements than `SolverBudget::max_refinements` allows | Already covered — `PlanningError::RefinementLimit` triggers fallback. |
| Item 7's full component-type lowering regresses the Phase 1 decoder's existing fallback | Phase 1 corpus snapshot tests catch any drift at the printer level. |
| Item 8 Path A blocked by item 9 timeline | Path B exception stays open; the deprecation window extends. |
| Item 10 cleanup accidentally removes an item a future slice would have reused | Only remove dead code whose consumer is also removed in the same commit; keep `#[allow(dead_code)]` on genuinely-held-for-future items. |

---

## 6. Entry point

Three threads can start in parallel:

1. **Item 1 (CP-SAT roundtrip).** Highest-leverage because it opens the solver results path. First slice: `component-opt-cpsat-wasmos/Cargo.toml` + `wasmos-runtime-api` + `wasmos-runtime-select` deps; `src/runtime.rs` with `solve_via_wasm` reading a stub path and returning `UNKNOWN` (end-to-end plumbing without a real OR-Tools build); then swap the stub for the real OR-Tools component once `~/git/or-tools-wasm/dist/` is produced.
2. **Item 4 (encoder canonical function section).** Unblocks the encoder tail. First slice: `component-backend/src/encode/canonical.rs` scaffold; lift one `canonical_abi` option (string-encoding) and emit it; unit test that round-trips a hand-built CSIR with a single canonical function through emit → re-decode.
3. **Item 9 (component-core-opt crate).** Prerequisite for Item 8 Path A. First slice: `crates/component-core-opt/Cargo.toml` + `src/lib.rs` scaffold with `optimize_core_modules` entry; wire `wasmos-binaryen-component-embed::BYTES` through `wasmos-runtime-api::Runtime::instantiate` (no direct wasmtime); migrate one `wasmos-binaryen-component-embed` integration test to depend on the new crate.

Items 2 + 3 (solver) chain off item 1. Items 5–7 (encoder) chain off item 4. Item 8 (removal) chains off item 9. Item 10 (cleanup) runs as the final sweep across the whole campaign.

Everything in this plan builds on those three first-slice landings.

---

## 7. Non-goals

- No new workspace deps.
- No new IR levels, no new passes.
- No new CLI subcommands.
- No change to the pass-through-safety-net semantics in `emit::emit_program`.
- No modification of the `wasmos-compose` or `wasmos-runtime-api` surface — this campaign is a consumer, not a modifier.
- No direct `wasmtime::*` imports anywhere on the new chain.
- No direct `wac-parser::*` imports in `component-compose`.
