# Component-Opt — Remaining Work

**Status:** Follow-on plan to `docs/design/component-opt-roadmap.md`.
**Trigger:** Roadmap Phases 1–18 are implemented and 78/78 tests green, but 11 items remain — some feature-gated by design, some scoped-down subsets of larger specs, some sequencing decisions.
**Scope:** every item explicitly deferred or scoped-down during the main roadmap campaign. Nothing new.
**Non-goals:** new architecture, new passes, new IR levels. Everything here closes a known gap in the shipped chain.

---

## 0. Guiding principles (same as the main roadmap)

1. No modification of the legacy `wasmos-component-opt` crate until item 10 lands.
2. Clean room — no copying from legacy; the new chain is authoritative.
3. Determinism everywhere.
4. Authority never widens.
5. Every new feature ships behind a hard-constraint verifier + a differential-oracle test.
6. Conventional-commits per `CLAUDE.md`.

---

## 1. The eleven items

Grouped by what unblocks what. Each item has: **why**, **what to build**, **where it lands**, **acceptance**, **effort band**, **dependencies**.

### Item 11 — Real `wasm-encoder` emission path (BIG)

**Why.** Today `component_backend::emit` returns the original `BinaryComponent.bytes` verbatim. Real rewrites (dead-component, dead-port, adapter-splice, round-trip elim, scalar replacement, host-handle, repflow annotations) edit CSIR, but the emitted `.wasm` still reflects the original binary. This is the single most substantive outstanding piece — the roadmap's whole point is "optimized CSIR produces optimized wasm".

**What to build.**
- `crates/component-backend/src/encode/`:
  - `mod.rs` — entry: `encode(program: &Program) -> Vec<u8>` picks pass-through vs encoder based on whether the root was edited (new `Program::is_edited()` flag toggled by any arena-GC or edit path).
  - `component.rs` — build a `wasm_encoder::Component` from CSIR root.
  - `types.rs` — lower every `Type` arena entry to `ComponentTypeSection` entries, honoring the full §12 enum.
  - `imports.rs` / `exports.rs` — emit the root's `imports` / `exports` vectors.
  - `instances.rs` — emit `ComponentInstance::{Instantiate, FromExports}` for every live Instance.
  - `canonical.rs` — emit `CanonicalOption`s for every `Function.canonical_abi`.
  - `nested.rs` — nested components emit via recursion when their `BinaryComponentId` points at edited CSIR, else their original bytes pass through.
  - `aliases.rs` — synthesize alias chains the front-end collapsed during decode (needs the Phase 1 origin provenance).
- `component-ir::Program::is_edited` + a `touch_root()` hook every mutating pass calls (`DeadComponentElim`, `DeadPortElim`, `TrivialAdapterElim`, `LiftLowerRoundTripElim`, `AggregateScalarReplacement`, `HostResourcePropagation`, `TransitiveRepresentationFlow`, `CapabilityMinimizationPass`, `BindingCanonicalize`, `AliasCanonicalize`).
- Determinism anchor: insertion order of every arena is the emission order.
- Pass-through remains the default when `!is_edited()` so byte-identical round-trip stays the Phase 2.4 guarantee.

**Where it lands.** `component-backend` crate.

**Acceptance.**
- A crafted test fixture whose `-O2 --verify-each` run removes an unused import must round-trip through `encode` → `wasmparser::Validator` cleanly, re-decode to CSIR with the removal reflected, and NOT equal the input bytes.
- Every Phase 1 corpus fixture that `-O2` leaves unchanged still emits byte-identical bytes (pass-through path preserved).
- New differential-oracle variant: baseline `-O0` bytes vs optimized `-O2` bytes must both validate, and the re-decoded CSIR fingerprints must differ in exactly the ways the pipeline remarks claim.

**Effort band.** L — biggest single item. ~1200 lines of lowering code + fixture coverage. Mirrors the shape of `component-frontend::binary` in reverse.

**Dependencies.** None. This is the item that most consumers of the new chain actually need.

---

### Item 1 — Phase 10 WasmOS runtime differential oracle

**Why.** The always-on oracle in `tests/differential_oracle.rs` already runs `wasmparser::Validator` + CSIR fingerprint equivalence. The stronger specified form — instantiate both components in a real runtime, invoke a canonical input vector per WIT world, compare return values + traps + resource-table state — is behind the `runtime-oracle` feature flag with an empty module.

**Hard rule (per `feedback_no_direct_wasmtime_in_fortunecookie` + `project_adr0029_fc_wasmtime_arc` + the WasmOS Runtime API Redesign):** this oracle MUST go through the `wasmos-runtime-api` + `wasmos-runtime-select` chain. **No direct `wasmtime::bindgen!` or `wasmtime::component::Component::from_binary` calls in `component-backend`.** The whole point of the ADR-0029 arc was to make engine-selection the runtime's job; the differential oracle inherits that contract.

**What to build.**
- `component-backend/Cargo.toml` under `[dev-dependencies]`, gated behind `[features] runtime-oracle`:
  ```toml
  wasmos-runtime-api = { workspace = true, optional = true }
  wasmos-runtime-select = { workspace = true, optional = true }
  ```
  No `wasmtime` dep. The selector resolves to a `SelectedRuntime` variant at runtime (`v48` / `wamr-cm` / future `edge`); the oracle doesn't care which.
- In `tests/differential_oracle.rs`, flesh out `mod runtime_oracle`:
  - For each Phase 1 corpus fixture, declare a canonical input vector per WIT world.
  - Instantiate both components through `wasmos_runtime_select::SelectedRuntime::instantiate(…)`. Call the primary export via the `host_iface` macros per the Execution Model Migration guide.
  - Record `(return_value, trap_shape, authority_derivation)`. Assert equivalence.
  - Second-adapter falsification (per the second-adapter arc memory): running the same oracle under `--features runtime-oracle,wamr-cm-backend` must produce the same equivalence verdict.
- Guard the whole module with `#[cfg(feature = "runtime-oracle")]`.
- CI: a `runtime-oracle` job that runs under both the v48 and wamr-cm selector variants.

**Where it lands.** `component-backend/tests/differential_oracle.rs` + `component-backend/Cargo.toml`. Zero `wasmtime` imports anywhere in the oracle path.

**Acceptance.**
- `cargo test -p component-backend --features runtime-oracle` is green on the Phase 1 corpus under the default `SelectedRuntime`.
- `grep -R 'wasmtime::' crates/component-backend/` returns nothing.
- A deliberately broken synthetic pass (crafted to drop a required import) fails the oracle with a clear diagnostic that cites the WIT contract, not a wasmtime-internal error.
- Cross-adapter smoke: v48 and wamr-cm agree on the equivalence verdict for every corpus fixture (modulo the known 6 wamr-cm divergences from the second-adapter arc memory).

**Effort band.** M. Thin layer over the already-shipped selector + bindgen machinery.

**Dependencies.** Item 11 (real emission) — pass-through means baseline bytes == optimized bytes, so the oracle has nothing to differentiate. The oracle only becomes a meaningful test once encode() can produce different bytes for an edited CSIR.

---

### Item 2 — Phase 17.5 wasm-smith fuzz coverage

**Why.** Deterministic smoke using the Phase 1 corpus runs today. Randomized coverage via `wasm-smith` is behind `smith-fuzz`.

**What to build.**
- Add `wasm-smith = { workspace = true, optional = true }` to `component-backend/Cargo.toml` under `[dev-dependencies]`, gated behind `[features] smith-fuzz`.
- Flesh out `mod smith` in `tests/fuzz_smoke.rs`:
  - Seed from a 128-bit constant (determinism); for each of 50 seeds derive a `wasm_smith::ConfiguredComponent`, encode to bytes.
  - Run decode → verify → emit → validate on each.
  - Record counts: how many smith-generated components had a feature the Phase 1 front-end doesn't yet recognize (opaque sections, async intrinsics beyond the known set). File each as a bug.
- CI: a `fuzz` job that passes `--features smith-fuzz` and runs with a 60-s wall budget.

**Where it lands.** `component-backend/tests/fuzz_smoke.rs` + `component-backend/Cargo.toml`.

**Acceptance.**
- `cargo test -p component-backend --features smith-fuzz` is green at a seed count of ≥50.
- Failing fixtures land in `tests/fixtures/smith-regressions/` as a regression corpus.

**Effort band.** S. Dep add + ~100 lines of harness.

**Dependencies.** None. Can land independently of item 11.

---

### Item 3 — Phase 6 full wit-parser integration

**Why.** `component_frontend::wit::lite` handles a strict subset (package / interface / scalar funcs). Full WIT — resources, worlds, variants, records, use-chains, versioning — is needed before Phase 7 capability analysis can reason about standalone WIT packages (as opposed to the embedded WIT the binary front-end decodes).

**What to build.**
- Add `wit-parser = { workspace = true }` (needs a workspace entry pinning to the tegmentum fork or the 0.253 crates.io version — pick one; the compose F2 arc shows 0.253 is already partially in Cargo.lock).
- `crates/component-frontend/src/wit/parser.rs`:
  - Entry: `decode_wit_resolve(resolve: &wit_parser::Resolve) -> Program`.
  - For each `wit_parser::World` → CSIR `World` with full WorldItem taxonomy (interfaces, functions, types, imported/exported component types).
  - For each `wit_parser::Interface` → CSIR `Interface` + its `functions`, `types`, `resources`.
  - Resources: nominal identity — one CSIR `ResourceId` per `wit_parser::TypeId` whose kind is `Resource`.
  - Variants / records / enums / flags / options / results / tuples / lists / maps / future / stream — full §12 coverage.
- Keep `wit-lite` for CLI smoke tests; the real parser becomes the default.
- `wasmos-componentc dump-csir --wit <path/to/wit/>` runs the real parser.

**Where it lands.** `component-frontend` crate.

**Acceptance.**
- Decode every `wit/deps/` world in the repo (`wasi:cli`, `wasi:io`, `wasi:filesystem`, `wasi:http`, `wasmos:identity`, `wasmos:authorization`) into CSIR; snapshot each.
- `reconcile(embedded_component, standalone_wit)` upgrades from name-match to structural equivalence (shared `FuncId` between embedded and standalone when the WIT signatures agree bit-for-bit).
- Mismatch produces a crisp diagnostic citing the first divergent field.

**Effort band.** M–L. ~800 lines of lowering + a snapshot corpus for every WASI world.

**Dependencies.** Blocks Item 9 (structural reconciliation) and strengthens Phase 7 (capability analysis gets a non-binary input).

---

### Item 4 — Compose via `wasmos-compose`, not `wac-parser`

**Why.** `component_compose::wac` handles a strict `component <name> = "<path>";` + `connect A.port -> B.port;` subset. The repo already has the `wasmos-compose` crate (see `project_wasmos_compose_f1_arc` memory + `docs/design/wasmos-compose-*`) with 103 lib tests covering F1/F2/F3 — redeclare-mode shim, bundled adapters, cross-version bridges, structural equivalence hints, etc. **Reuse it.** No new `wac-parser` workspace dep.

**Hard rule.** `component-compose` depends on `wasmos-compose`, NOT on `wac-parser` directly. `wasmos-compose` already consumes `wac-parser` internally and has for every arc that landed; wrapping that proven surface is the right path.

**What to build.**
- Add `wasmos-compose = { path = "../wasmos-compose" }` (or `{ workspace = true }` — match whatever the F2 arc landed) to `crates/component-compose/Cargo.toml`.
- `crates/component-compose/src/wasmos_compose_bridge.rs`:
  - Entry: `parse_and_compose(wac_source: &str, participant_bytes: &HashMap<String, Vec<u8>>) -> Program`.
  - Hand the source to `wasmos_compose::parse_document(…)`; take the returned structured plan.
  - Lower each plan node to the existing `ComposeBuilder` operations:
    - `let name = new pkg:name { ... };` → `builder.add_component(name, bytes)`.
    - Spread connections (`...io`) → `builder.connect(…)` for every port in the spread set.
    - Explicit connections → `builder.connect(…)`.
    - `export app;` → mark as root export.
  - Preserve wac-lite as `parse_wac_lite` for the lightweight tests that use it today.
- Make `wasmos-componentc compose`:
  - Default path: `parse_and_compose(…)` through the full wasmos-compose stack.
  - Fallback: `parse_wac_lite(…)` only when `wasmos-compose` returns a parse error, with a loud diagnostic naming both failures.
- Inherit the F2 shim: when wasmos-compose returns a cross-version warning, propagate it to a `component_opt::Remark` so `--explain` surfaces it. CI mode `WASMOS_COMPOSE_STRICT_VERSION=1` from the F2 arc stays respected.

**Where it lands.** `component-compose` crate + a small Cargo.toml edit.

**Acceptance.**
- Every `.wac` file under `components/compositions/` parses through `wasmos-compose` cleanly.
- End-to-end: compose a Phase 1 fixture pair through `wasmos-compose`, emit, round-trip.
- Determinism: two runs produce the same composed bytes.
- F2 regressions (the 103 wasmos-compose lib tests + kanidm slice2b) all still pass — we're a consumer, not a modifier.
- `grep -R 'wac_parser::' crates/component-compose/` returns nothing (we go through wasmos-compose).

**Effort band.** S–M. ~200 lines of bridge + fixture coverage. The hard parts are already in wasmos-compose.

**Dependencies.** None. The wasmos-compose F2 arc is landed (see memory `project_wasmos_compose_f1_arc`).

---

### Item 5 — Phase 8 CP-SAT backend adapter

**Why.** `CpSatPlanner` is a skeleton that transparently falls back to the greedy planner. The real backend talks to the OR-Tools CP-SAT wasm component at `~/git/or-tools-wasm/` through an in-tree adapter crate that doesn't exist yet.

**What to build.**
- New crate: `crates/component-opt-cpsat-wasmos/`.
  - Pattern: identical to `security-model-verifier-z3-wasmos` from FC-0032. Layered over `wasmos-runtime-api::Runtime`, loads the OR-Tools wasm component through content-addressed bytes.
  - WIT surface: whatever `~/git/or-tools-wasm/wit/` ships; wrap `solve(problem: solve-input) -> solve-result` as a Rust fn.
  - Marshaling: OIR `Constraint` + `Candidate` + `Objective` → the OR-Tools problem shape. The marshaler is reusable code the greedy planner can also consume for the Phase 10 differential test.
- Update `component_opt::opt::planner::cpsat::CpSatPlanner`:
  - When the `component-opt-cpsat-wasmos` adapter is available, invoke it.
  - On timeout / UNKNOWN / adapter-missing, fall back to greedy (existing behavior).
  - On OPTIMAL / FEASIBLE, verify through the Phase 9 semantic checker before accepting.

**Where it lands.** New `crates/component-opt-cpsat-wasmos/` + edits to `component-opt`.

**Acceptance.**
- `tests/solver_acceptance.rs` (A/B/C/D fixture) runs under CP-SAT and matches brute-force oracle.
- Solver budget enforced: a 10-ms budget on a 20-candidate model returns within budget (feasible or UNKNOWN, never hang).
- Deterministic variable + constraint ordering: two runs on the same input produce the same plan.

**Effort band.** L. New crate scaffold (small) + marshaling (~400 lines) + the hard part: understanding the OR-Tools wasm WIT contract and mapping objectives / constraint classes.

**Dependencies.** Needs `~/git/or-tools-wasm/` built and installed. See `reference_or_tools_wasm_location.md` memory entry.

---

### Item 6 — Phase 9 Z3 semantic adapter

**Why.** `AcceptAllChecker` is a placeholder. Real adapter talks to Z3 wasm at `~/git/z3-wasm/` via a planned `component-opt-z3-wasmos` crate.

**What to build.**
- New crate: `crates/component-opt-z3-wasmos/`.
  - Same pattern as FC-0032's `security-model-verifier-z3-wasmos` — the pattern is already in-tree; copy its structure.
  - Expose `check_sat(smt-problem) -> sat-result` and `check_sat_with_core(…)` for unsat-core-driven blocking clauses.
- `component_opt::opt::planner::semantic`:
  - Replace `AcceptAllChecker` with the real Z3-backed checker (feature-gated so builds without the sibling checkout still work).
  - First semantic domain: authority preservation. Encode `AuthorityEffect` + current `AuthorityDomain` from `wasmos-component` as Z3 assertions.
  - Second semantic domain: resource lifetime. Encode `owns`, `borrows`, `drops`, `precedes`, `same_resource` predicates.
- Hybrid refinement loop in `component_opt::opt::pipeline::run_fixed_point`:
  - CP-SAT proposes → Z3 validates → unsat-core becomes blocking clause → CP-SAT replans.

**Where it lands.** New `crates/component-opt-z3-wasmos/` + edits to `component-opt`.

**Acceptance.**
- Solver §51 acceptance fixture extended: one of the four candidates widens authority. Hybrid rejects it via Z3; CP-SAT's second iteration selects the authority-safe alternative.
- The learned-clause count on the refinement loop is bounded by `SolverBudget::max_refinements`.
- A deliberately malformed semantic encoding returns `Unknown` cleanly (never silently accepted).

**Effort band.** L. Mirrors FC-0032's Z3 adapter.

**Dependencies.** Needs `~/git/z3-wasm/` installed. Builds on item 5 if hybrid refinement is to drive CP-SAT; standalone semantic validation works independently.

---

### Item 7 — Phase 5.2 ScalarForwarding separation

**Why.** Today `ScalarForwarding` is a diagnostic companion to `LiftLowerRoundTripElim`. The spec describes it as a distinct rewrite that handles the scalar case even when the full round-trip pattern doesn't match.

**What to build.**
- `component_opt::canonical::ScalarForwarding::run` becomes a real rewrite:
  - Walk every `Connection` whose carried function is scalar-only.
  - If `can_forward(…, AccessMode::Read)` returns `Yes`, mark the connection's producer port with `Transport::Direct` via origin annotation.
  - Register the rewrite as a candidate in the OIR layer so CP-SAT can pick it against other scalar-handling strategies.

**Where it lands.** `component-opt::canonical`.

**Acceptance.**
- A fixture with a scalar-only connection NOT part of a round-trip pair still gets the forwarding annotation.
- Idempotence preserved: second run of the pass is NoChange.
- Differential oracle green on the Phase 1 corpus.

**Effort band.** S. ~100 lines.

**Dependencies.** None directly. Item 11 makes the annotation observable in emitted bytes.

---

### Item 8 — Phase 5.3 AdapterFusion separation

**Why.** Same story as item 7. Today `AdapterFusion` is a diagnostic companion to `TrivialAdapterElim`. The spec distinguishes "fuse two adjacent canonical adapters that share options" from "remove an identity adapter".

**What to build.**
- `component_opt::canonical::AdapterFusion::run`:
  - Pattern: two connected adapter components A → B whose canonical-ABI option bundles are compatible (same string-encoding, same memory arg, same realloc arg, …).
  - Rewrite: create a synthetic fused adapter, redirect connections, GC the two originals.
  - Guard: skip if the fused adapter would introduce a new capability (consult `wasmos-component::authority::check_effect_is_authority_safe`).

**Where it lands.** `component-opt::canonical` + a new synthetic-adapter helper in `component-middle` so the GC pass can materialize the fused adapter.

**Acceptance.**
- Hand-built fixture with two adjacent adapters whose options agree fuses to one; the compacted CSIR has `component_count - 1`.
- Hand-built fixture with incompatible options does NOT fuse (safety).
- Authority-widening fusion attempt is rejected by the authority-safe guard.

**Effort band.** S–M. ~250 lines.

**Dependencies.** Item 11 (so the emitted bytes reflect the fused adapter) — but the CSIR-level rewrite can land now.

---

### Item 9 — Phase 7 structural reconciliation

**Why.** `component_frontend::wit::reconcile` is currently a name-match: it fails if a standalone WIT names an interface the component doesn't export. The spec is stronger: structural equivalence between the embedded WIT type section and the standalone WIT.

**What to build.**
- `component_frontend::wit::reconcile` grows a structural comparator:
  - For each named interface pair, zip functions + types + resources.
  - For each function pair, assert same param count, same result count, same param types up to structural equivalence (via a new `component_ir::types::structurally_equal` helper).
  - For each resource pair, assert same representation; nominal identity is preserved via `ResourceId` matching when the standalone WIT is used as the authoritative definition.
- `ReconciliationError` grows a `StructuralMismatch { interface, function, field }` variant.

**Where it lands.** `component-frontend::wit` + a new `component_ir::types::structurally_equal` helper.

**Acceptance.**
- Decode `wasi:filesystem` embedded WIT from `zerofs-wasm.component.wasm`, reconcile against `wit/deps/wasi-filesystem/` standalone WIT → `Ok(())`.
- A hand-edited standalone WIT with a swapped param type → `Err(StructuralMismatch { … })` naming the exact function.

**Effort band.** M. ~400 lines of comparator + fixture coverage.

**Dependencies.** Item 3 (full wit-parser) — the current wit-lite subset can't represent enough of a world for a meaningful structural check.

---

### Item 10 — Phase 18 execute the migration

**Why.** Migration doc exists; parity audit says ready; downstream path-deps and crate removal haven't run.

**What to build.**
- Slice 18.3: migrate every downstream crate's `wasmos-component-opt` path-dep to the new chain.
  - Enumerate: `grep -lR 'wasmos-component-opt' crates/ examples/ runtime/ --include=Cargo.toml`.
  - For each hit, replace `wasmos-component-opt::ir::*` → `component-ir`, `wasmos-component-opt::reader::*` → `component-frontend`, etc.
  - Rebuild each affected crate; run its tests.
- Slice 18.4: `rm -rf crates/wasmos-component-opt`; final workspace rebuild.
- Optional slice 18.2: `wasmos-component-opt-shim` compat binary dispatching legacy flags to `wasmos-componentc`. Keep it one release cycle.

**Where it lands.** Downstream crates + workspace manifest.

**Acceptance.**
- No workspace crate references `wasmos-component-opt`.
- `cargo test --workspace` green.
- `wasmos-componentc` is the only entry point.

**Effort band.** M. Mechanical but spread across every downstream consumer.

**Dependencies.** Items 11 + 1 — migration should not run until the new chain's emission produces functionally-equivalent bytes to the legacy optimizer AND the Wasmtime differential oracle agrees.

---

## 2. Sequencing

Dependency DAG:

```
Item 11 (encoder) ────────────────────┐
    │                                 │
    ├─► Item 1 (wasmtime oracle)      │
    │                                 │
    └─► Item 8 (adapter fusion emits) │
                                      │
Item 3 (wit-parser) ─► Item 9 (recon) │
                                      │
Item 4 (wac-parser)                   │
                                      │
Item 2 (wasm-smith)                   │
                                      │
Item 5 (cpsat adapter) ─► Item 6 (z3 adapter)
                                      │
Item 7 (scalar fwd)                   │
                                      │
                                      ▼
                             Item 10 (migration)
```

**Milestone bands:**

- **M11 — Real emission** (item 11): the single blocker on everything bytes-level. Target first.
- **M12 — Full WIT/WAC** (items 3 + 4): workspace-dep additions, independent, land together.
- **M13 — Differential + fuzz** (items 1 + 2): need M11 to be meaningful.
- **M14 — Semantic rigor** (items 7 + 8 + 9): CSIR-level enhancements; items 7–8 land independent of M11, item 9 needs M12.
- **M15 — Solver reality** (items 5 + 6): both solver adapters; order 5 then 6 so hybrid refinement has CP-SAT to drive.
- **M16 — Retirement** (item 10): once M11 + M13 agree, migrate downstream and remove the legacy crate.

---

## 3. Workspace manifest edits required

A single edit lands most of this. Add to `/Users/zacharywhitley/git/wasmos/Cargo.toml` `[workspace.dependencies]` only what's actually new:

```toml
wasm-encoder = { git = "https://github.com/tegmentum/wasm-tools.git", branch = "wasmos/component-instantiate-exports-0.253" }
wit-parser   = { git = "https://github.com/tegmentum/wasm-tools.git", branch = "wasmos/component-instantiate-exports-0.253" }
wasm-smith   = { version = "0.253" }
```

Explicitly NOT added:
- `wac-parser` — item 4 goes through `wasmos-compose` (already in workspace).
- `wasmtime` — item 1 goes through `wasmos-runtime-api` + `wasmos-runtime-select` (already in workspace). Any direct `wasmtime::*` import in the new chain is a bug per ADR-0029 and the engine-independence arc.

Then `[workspace.members]` picks up the two new crates:

```
crates/component-opt-cpsat-wasmos
crates/component-opt-z3-wasmos
```

The existing `crates/*` glob already picks these up, so no explicit member-add is strictly required.

---

## 4. Acceptance for the follow-on campaign as a whole

The campaign is **done** when:

1. `cargo test --workspace --features wasmtime-oracle,smith-fuzz` is green.
2. Running `wasmos-componentc optimize X --opt-level O3 -o Y && wasm-validate Y` succeeds AND `cmp X Y` differs for a corpus fixture that `-O3` has actual rewrites to apply.
3. Every `.wac` plan in `components/compositions/` round-trips through `wasmos-componentc compose`.
4. The Phase 1 corpus's `dump-csir --wit <standalone-wit-path>` reconcile-checks structurally against each component's embedded WIT.
5. The acceptance §51 fixture, extended with an authority-widening candidate, demonstrates the hybrid refinement loop rejecting it via Z3.
6. `crates/wasmos-component-opt/` no longer exists; `grep -R wasmos-component-opt crates/ runtime/ examples/` returns nothing.
7. The `component-opt-roadmap.md` risk register has every row either closed or explicitly deferred with a reason.

---

## 5. Non-goals (restated)

- No new WIT syntax, no new WAC syntax.
- No new IR levels.
- No replacement of `wasmparser`, `wit-parser`, `wac-parser`, `wasm-encoder`, `wasm-smith`.
- No change to CLI output format of either `wasmos-component-opt` (during deprecation window) or `wasmos-componentc`.
- No new Component Model features beyond what the embedded WIT already describes.

---

## 6. Risk register (follow-on-specific)

| Risk | Mitigation |
|---|---|
| `wasm-encoder` section ordering differs from the original binary and breaks pass-through byte-identity on a corpus fixture that `-O0` leaves unchanged | Pass-through path remains hard-coded for `!is_edited()`; encoder only runs when a mutating pass flipped the flag. The flag is set only by passes that actually changed arena contents. |
| Wasmtime version drift between the oracle feature and the rest of the workspace | Use the workspace's existing `wasmtime` pin from `runtime/wasmtime/v48`; do not add a second pin. |
| `wit-parser` / `wac-parser` version choice conflicts with the F2 arc's current pins | Match the F2 arc's pin exactly (currently 0.253 tegmentum fork); land this in a single Cargo.toml commit with a note referencing the F2 memory entry. |
| OR-Tools wasm component surface changes between build and consumption | Content-address the component bytes in the adapter crate; mismatch fails loudly. Mirror FC-0032's handling. |
| Z3 solver timeout on complex semantic constraints | `SolverBudget::z3_timeout_ms` already caps; the hybrid loop treats `Unknown` as fallback-to-greedy. |
| Migration breaks a downstream path-dep I missed | Slice 18.2 shim; one release-cycle deprecation window. |
| wasm-smith generates a feature the Phase 1 front-end doesn't know how to decode | Regression corpus under `tests/fixtures/smith-regressions/`; each becomes an issue to add to the decoder. |
| Capability-widening detection has false positives on a corpus fixture that already imports `other` capabilities | Audit `wasmos-component::capability::capability_for_interface` against the Phase 1 corpus; expand the registry; add a lookup-fallback test fixture. |

---

## 7. Effort summary

| Item | Band | Approx LoC | Blocks |
|---|---|---|---|
| 11. Real wasm-encoder emission | L | ~1200 | 1, 8, 10 |
| 1. Wasmtime engine oracle | M | ~400 | 10 (meaningful oracle) |
| 2. wasm-smith fuzz | S | ~150 | — |
| 3. Full wit-parser | M–L | ~800 | 9 |
| 4. Full wac-parser | M | ~600 | — |
| 5. CP-SAT adapter crate | L | ~900 + marshal | 6 (hybrid) |
| 6. Z3 adapter crate | L | ~900 + domains | 10 (strong oracle) |
| 7. ScalarForwarding separate | S | ~100 | — |
| 8. AdapterFusion separate | S–M | ~250 | 11 (visible rewrites) |
| 9. Structural reconciliation | M | ~400 | 10 (readiness) |
| 10. Migration execution | M | mechanical | — |
| **Total** | | **~5700 + reviews** | |

The campaign is comfortably one release's worth of work when sequenced. The critical path is item 11 → item 1 → item 10. Items 3–4 and 5–6 are parallel-safe. Items 2, 7, 8, 9 are drop-in whenever their dependencies clear.

---

## 8. Entry point

Start with item 11. Everything else gains observational value once optimizations actually appear in emitted bytes.

The first concrete slice of item 11:

- `crates/component-backend/src/encode/mod.rs` with `encode(program) -> Vec<u8>`.
- `crates/component-ir/src/program.rs` adds `is_edited: bool` + `touch_root(&mut self)`.
- Every mutating pass in `component-opt` calls `program.touch_root()` after a successful rewrite.
- `component_backend::emit::emit_program` dispatches: pass-through when `!program.is_edited()`, else `encode::encode(program)`.
- First acceptance test: a program with a single component and no edits emits byte-identical to the input (pass-through preserved).
- Second acceptance test: the same program after `DeadComponentElim` removed a nested dead component emits bytes that validate AND re-decode to CSIR missing the nested component.

Everything in the follow-on plan builds on that first slice.
