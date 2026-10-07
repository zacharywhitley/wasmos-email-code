# Component-Opt Compiler Architecture — Implementation Roadmap

**Status:** Living roadmap (sequencing + acceptance criteria for Phase 2 through end-state)
**Scope:** All work remaining after the Phase 1 CSIR foundation landed in `crates/component-ir`, `crates/component-frontend`, `crates/wasmos-componentc`.
**Design references:**
- `docs/design/component-opt-solver-planning.md` — solver-guided optimization layer
- `docs/design/component-opt-zero-copy.md` — zero-copy / WIT boundary optimization

---

## 0. What is done

**Phase 1 (CSIR Foundation) — LANDED.** Deliverables, all green:

- Three parallel workspace crates: `component-ir`, `component-frontend`, `wasmos-componentc`.
- Typed IDs, generic `Arena<Id,T>`, full Component Model type arena (`own<T>`, `borrow<T>`, `future<T>`, `stream<T>`, `map<K,V>`, nominal resources).
- `Interface`, `World`, `Component`, `Instance`, `Port`, `Connection`, `Origin`, `MetadataStore`, `TargetFeatures`.
- Depth-aware recursive binary decoder (fixes the existing reader's range-capture limit).
- Structural verifier covering referential + resource + instance + origin integrity.
- Deterministic textual CSIR printer.
- `wasmos-componentc dump-csir <component.wasm> [--origins] [-o <path>]`.
- Ten committed golden snapshots + a determinism check.
- Zero modifications to `crates/wasmos-component-opt/`.

Everything that follows builds on this foundation. The existing `wasmos-component-opt` crate stays untouched until Phase 18.

---

## 1. Guiding constraints (apply to every phase)

1. **No regressions in the existing `wasmos-component-opt` crate** until Phase 18 migration.
2. **New work lives in the new crates** (`component-ir`, `component-frontend`, `component-middle`, `component-backend`, `wasmos-componentc`, future `component-opt`, `component-compose`, `wasmos-component`).
3. **Clean room.** Do not import or copy the old `src/ir`, `src/reader`, `src/passes`.
4. **Determinism everywhere.** Insertion-order arenas, stable IDs, stable iteration, fixed solver seeds, deterministic tie-breaking.
5. **Correctness over cleverness.** Every optimization is reversible to the canonical-ABI reference execution.
6. **Authority is a hard constraint, not a cost.** No optimization may widen observable authority.
7. **Fallback never bricks the compiler.** Timeouts, UNKNOWN, unsupported constructs all fall back to a legal unoptimized path.
8. **No new deps without a reason.** Prefer the pinned workspace deps (`wasmparser`, `wit-parser`, `wasm-encoder`, `wasmprinter`, `anyhow`, `thiserror`, `clap`).
9. **Conventional-commits per `CLAUDE.md`.** No references to Claude or Anthropic in commits.

---

## 2. Crate layout (end-state)

```
crates/
├── component-ir/              (Phase 1 — landed; expanded Phase 2, 7, 12)
├── component-frontend/        (Phase 1 — landed; expanded Phase 3, 6)
├── component-middle/          (Phase 2 — CEIR, lowering, analyses)
├── component-backend/         (Phase 2 — binary emission, round-trip)
├── component-compose/         (Phase 3 — composition, WAC, providers)
├── component-opt/             (Phase 4+ — pass manager, passes, OIR, planners)
├── wasmos-component/          (Phase 7 — WasmOS annotation layer; §56 original design)
├── wasmos-componentc/         (Phase 1 — landed; subcommands added each phase)
└── wasmos-component-opt/      (legacy; retained until Phase 18)
```

Dependency direction stays strictly tiered: `component-ir` depends on nothing new; each later crate depends only on lower tiers. `wasmos-component` is the only crate allowed to carry WasmOS-specific concepts.

---

## 3. Phase 2 — CEIR Foundation and Round-Trip Emission

**Design:** §5, §31, §49, §50, §60 of the original architecture.
**New crates:** `component-middle`, `component-backend`.
**Depends on:** Phase 1.

### Scope

CEIR is the execution-level IR: operations (lift, lower, resource.new / .drop / .rep, start, task.*), canonical ABI options as first-class on-op metadata, core-module references, memory/realloc/post-return/callback bindings. CEIR is produced from CSIR by lowering; it is consumed by the backend to emit a valid `.wasm` component.

### Slices

- **2.1 CEIR data model** (`component-middle/src/ceir/`): `Op`, `OpKind` (Lift, Lower, ResourceNew/Drop/Rep, Start, TaskReturn, StreamNew, FutureNew, etc.), `CanonicalOptionBundle`, `BlockId`, `OpArena`. Deterministic iteration; typed op-id newtypes.
- **2.2 csir → ceir lowering** (`component-middle/src/lower/`): one lowering function per CSIR port kind. Each canonical function in CSIR produces a `Lift` or `Lower` op in CEIR with its full `CanonicalOptionBundle` preserved. Component Start and instance exports lower to the right op shapes.
- **2.3 Binary emission** (`component-backend/src/emit/`): `emit(&Program) -> Vec<u8>` using `wasm-encoder`. Preserves `BinaryComponents` for byte-identical pass-through where no CSIR edit occurred (round-trip optimum: `decode → emit` returns the input bytes verbatim for unoptimized inputs).
- **2.4 Validator round-trip harness** (`component-backend/tests/`): for every Phase 1 corpus fixture, `emit(decode(bytes))` must `wasmparser::Validator::validate_all` cleanly, and the re-decoded CSIR must match the original CSIR via deterministic printer.
- **2.5 CLI**: `wasmos-componentc emit-wasm <input> [-o <path>]` subcommand.

### Acceptance

- All ten Phase 1 corpus fixtures round-trip: `bytes → CSIR → CEIR → bytes'` where `bytes'` validates and `CSIR(bytes') ≡ CSIR(bytes)`.
- A separate 50-fixture `wasm-smith`-generated corpus round-trips.
- Byte-identical emission for untouched inputs (determinism anchor for Phase 4+ transformation testing).

---

## 4. Phase 3 — Composition and Provider Resolution

**Design:** §10, §28, §61 of the original architecture.
**New crate:** `component-compose`.
**Depends on:** Phase 2.

### Scope

CSIR already has `Connection` and `Endpoint`. Phase 3 makes them first-class: a `Program` can hold multiple `Component`s with explicit `Connection` edges, and composition produces a new synthesized `Component` emitting as a single valid `.wasm` component.

### Slices

- **3.1 Composition semantics in CSIR**: finalize `Connection` validation in `verify.rs` (bidirectional endpoint check, type compatibility matrix, resource-identity preservation across the edge).
- **3.2 Programmatic composition API** (`component-compose/src/api.rs`): `ComposeBuilder` that takes multiple `BinaryComponentId`s + a connection plan, returns a composed `Component`.
- **3.3 WAC front-end** (`component-compose/src/wac/`): parse `.wac` into `ComposeBuilder` operations. Reuse `wac-parser` from the existing workspace deps.
- **3.4 Provider resolution** (`component-compose/src/providers/`): named provider registry + override; integrates with the existing `wasmos-compose` provider model.
- **3.5 CLI**: `wasmos-componentc compose <plan.wac> [--provider name=path]... [-o out.wasm]`.

### Acceptance

- Compose two Phase 1 fixtures (producer + consumer) through a declared connection, emit a composed component, round-trip, run through `wasmparser::Validator`.
- Replace the existing `wasmos-compose` test cases that pass today under the new path; parity on at least five composed fixtures.
- Multi-component composition with resource threading preserves nominal resource identity across the composed binary.

---

## 5. Phase 4 — Pass Manager + Deterministic Passes

**Design:** §23–§27, §42–§48 of the original architecture.
**New crate:** `component-opt`.
**Depends on:** Phases 2, 3.

### Scope

The infrastructure every subsequent phase runs on: `Pass` trait, `Analysis` trait, analysis manager with invalidation, verifier-each gating, and the first wave of deterministic, non-interacting transformations.

### Slices

- **4.1 Pass + Analysis infrastructure** (`component-opt/src/pass/`): `trait Pass { fn run(&self, p: &mut Program, am: &mut AnalysisManager) -> PassResult; }`, `trait Analysis { type Output; fn compute(…) -> Self::Output; fn invalidated_by(&self, pass: &dyn Pass) -> bool; }`, `AnalysisManager` with memoization + invalidation.
- **4.2 Pass pipeline levels**: `-O0`, `-O1`, `-O2`, `-O3`, `-Oz`. Each profile is a declared sequence of pass constructors.
- **4.3 Alias canonicalization pass** — resolve any residual CSIR alias chains to direct ID references; strict post-condition.
- **4.4 Dead-component elimination** — remove any `Component` unreachable from the program root.
- **4.5 Dead-import / dead-export elimination** — drop ports with no incoming/outgoing connection and no required-by-root status.
- **4.6 Binding canonicalization** — normalize `Instance.bindings` to insertion-order; detect/reject conflicting bindings.
- **4.7 Trivial adapter elimination** — remove identity lift/lower sequences and no-op canonical conversions discoverable without flow analysis.
- **4.8 `--verify-each`** — run `component_ir::verify` after every pass under this flag; integration-tested against all Phase 2+3 fixtures.
- **4.9 `--explain`** — per-pass remark log (empty for Phase 4; populated by later passes).

### Acceptance

- Every pass is idempotent: running it twice yields byte-identical CSIR the second time.
- Full `-O2` pipeline is a fixed point on the Phase 1 corpus (no pass fires on the second iteration).
- `--verify-each` on the full corpus is green.
- Analysis manager correctly invalidates (unit tests with handcrafted bad invalidation declarations fail noisily).

---

## 6. Phase 5 — Canonical ABI Optimizer (Pre-Solver)

**Design:** §35, §36, §63 of the original architecture.
**Lives in:** `component-opt`.
**Depends on:** Phase 4.

### Scope

The first optimization family that genuinely saves work, built with deterministic heuristics so Phase 6+ has a known baseline to compare against.

### Slices

- **5.1 Lift/lower round-trip elimination** — pair detector + rewriter.
- **5.2 Scalar forwarding** — SSA-propagate primitives across adjacent lift/lower sites (zero-copy §15.2).
- **5.3 Adapter fusion** — merge sequential canonical adapters with compatible options.
- **5.4 Static cost model v0** — stub `CostVector` with placeholder weights; emits remarks under `--explain`.

### Acceptance

- On a crafted "producer → identity-adapter → consumer" fixture, `-O2` eliminates the adapter and round-trips.
- Measurable size reduction on `zerofs-wasm` and `runtime-fixture-p3` after `-O2`.
- Oracle: unoptimized vs optimized runs of each corpus fixture produce identical observable behavior (differential test via a tiny host harness).

---

## 7. Phase 6 — WIT Front-End

**Design:** §56 original architecture (`component-frontend::wit`).
**Lives in:** `component-frontend` (expanded).
**Depends on:** Phase 1.

### Scope

Standalone `.wit` package parsing into CSIR, independent of a wasm component. Required before capability/authority analysis so world/interface contracts have a non-binary source.

### Slices

- **6.1 `wit-parser` integration** — convert `wit_parser::Resolve` into CSIR `Interface`, `World`, `Function`, `Type`.
- **6.2 Standalone WIT ingestion** — `decode_wit(dir_or_file) -> Program`.
- **6.3 Embedded-WIT reconciliation** — when a decoded component carries a type section describing a world, verify it matches a referenced standalone WIT package; emit a reconciliation diagnostic if divergent.
- **6.4 CLI**: `wasmos-componentc dump-csir --wit <path>`.

### Acceptance

- Decode `wit/deps/` worlds already present in the repo; snapshot round-trip to CSIR.
- Reconcile `wasi:cli`, `wasi:io`, `wasi:filesystem`, `wasmos:identity`, `wasmos:authorization` worlds against decoded components that import them.
- A deliberately mismatched (hand-edited) component produces a clean reconciliation error, not a crash.

---

## 8. Phase 7 — Capability / Authority Analysis

**Design:** §21, §38–§40 original architecture; §47 of `component-opt-zero-copy.md`.
**New crate:** `wasmos-component` (the WasmOS annotation layer).
**Depends on:** Phases 4, 6.

### Scope

Introduce authority as a first-class program property so later optimization phases can enforce the hard constraint that no optimization widens observable authority.

### Slices

- **7.1 Capability model** — `Capability`, `CapabilitySet`, `AuthorityDomain` in `wasmos-component`. Map WIT interfaces → canonical capability tags (filesystem, network, time, random, …).
- **7.2 Authority propagation analysis** — compute per-component and per-instance authority as the union of imported capabilities, bounded by any declared policy annotation.
- **7.3 Policy barrier recognition** — connections carrying a mediator component are tagged as `BoundaryClass::Capability` (per zero-copy §25); authority does not flow transparently across these edges.
- **7.4 Capability minimization pass** — remove imported capabilities with no reachable use; emit remark; refuse to remove if a mediator is present on the import.
- **7.5 Pass contract**: every pass declares `AuthorityEffect` (Preserve / Remove / Introduce / Merge). Pass manager rejects any plan whose composed effect introduces a capability not present on the input.

### Acceptance

- `zerofs-wasm` + `wasmos:filesystem` test fixture: capability minimization proves and removes an unused `wasi:random/random` import without touching reachable `wasi:filesystem/types`.
- A deliberately-malicious synthetic pass that would merge filesystem into a network-only component is rejected by the pass manager with a precise authority-violation diagnostic.

---

## 9. Phases 8–11 — Solver Infrastructure

**Design:** `docs/design/component-opt-solver-planning.md` (§1–§52).
**Lives in:** `component-opt/src/opt/`.
**Depends on:** Phases 4, 5, 7.

### Phase 8 — OIR + Greedy + CP-SAT

- **8.1 OIR data model** (`component-opt/src/opt/model/`): `Candidate`, `CandidateId`, `Constraint`, `DecisionExpr`, `DecisionVar`, `CostVector`, `OptimizationProfile`, `SolverBudget`, `OptimizationPlan`, `SemanticCertificate`. No solver dependency.
- **8.2 Candidate discovery** (`component-opt/src/opt/discovery/`): one discovery module per family — adapter fusion, inlining, specialization, boundary elimination. Discovery emits candidates; it does not select.
- **8.3 Greedy planner** (`component-opt/src/opt/planner/greedy.rs`): dependency-respecting, conflict-respecting, cost-maximizing greedy baseline.
- **8.4 CP-SAT backend** (`component-opt/src/opt/planner/cpsat/`): lower OIR to CP-SAT by speaking to the OR-Tools wasm component at `~/git/or-tools-wasm/` (sibling checkout, same pattern as `z3-wasm`; `wit/` carries the surface and `host/` carries the runtime loader). Boolean candidate vars, Implies/Excludes/ExactlyOne, scaled integer costs, lexicographic objectives via staged solves. Deterministic variable + constraint ordering. Follows the `security-model-predicate-wasmos` adapter pattern: an in-tree `component-opt-cpsat-wasmos` crate layered over `wasmos-runtime-api::Runtime`, loading the CP-SAT component through content-addressed bytes.
- **8.5 Transactional application + rewrite scheduler** (`component-opt/src/opt/plan/`): topologically schedule selected candidates by declared `reads/writes/creates/deletes`; apply atomically; verify; discard on failure.
- **8.6 Model dumping**: `--dump-opt-model`, `--dump-cpsat`, `--dump-opt-plan`.

### Phase 9 — Z3 Semantic Checker + Hybrid Refinement

- **9.1 Z3 adapter** (`component-opt/src/opt/planner/z3/`): translate `SemanticConstraint` to Z3 assertions by speaking to the Z3 wasm component at `~/git/z3-wasm/` (sibling checkout, same pattern already used by FC-0032's `security-model-verifier-z3-wasmos`). An in-tree `component-opt-z3-wasmos` crate layered over `wasmos-runtime-api::Runtime` loads the Z3 component through content-addressed bytes and exposes `check_sat` / `check_sat_with_core` seams. Timeout + resource limit configured per `SolverBudget` via Z3's standard parameters.
- **9.2 First semantic domain — authority preservation**: encode `Authority(S') ⊆ AllowedAuthority(S)` for every candidate.
- **9.3 Second semantic domain — resource lifetime**: encode `owns`, `borrows`, `drops`, `precedes`, `same_resource` predicates and the Component Model invariants that constrain them.
- **9.4 Hybrid refinement loop** (`component-opt/src/opt/planner/hybrid.rs`): CP-SAT proposes, Z3 validates, Z3 unsat core projects to a CP-SAT blocking clause, CP-SAT replans. Terminate on valid plan or refinement limit.

### Phase 10 — Solver Verification + Diagnostics

- **10.1 Exhaustive oracle** — enumerate all plans for `N ≤ 16`; assert `brute_force == CP-SAT == Z3`.
- **10.2 Differential CP-SAT ↔ Z3** on small models.
- **10.3 Property tests** — generate random candidate graphs; assert hard-constraint satisfaction + determinism + objective-matches-brute-force for small cases.
- **10.4 Metamorphic tests** — adding a dominated candidate never worsens the optimum; raising a candidate's cost never makes it more attractive; impossible candidates leave the optimum unchanged.
- **10.5 `--explain`** — per-region, per-candidate dispositions with reasons, costs, and Z3-cited conflicts.

### Phase 11 — Fixed-Point Pipeline

- **11.1 Incremental analysis manager** — invalidate only affected analyses between rounds.
- **11.2 Fixed-point driver** (`component-opt/src/opt/pipeline/fixed_point.rs`): the canonicalize → analyze → discover → plan → apply → canonicalize + DCE → repeat loop.
- **11.3 Convergence detection** — IR fingerprint + objective-value history; terminate on recurrence; diagnostic in debug.
- **11.4 Plan caching** — hash `(IRRegion, Analyses, Profile, CostModelVersion, SemanticModelVersion, CompilerVersion)` → `OptimizationPlan`.

### Acceptance for Phases 8–11

The acceptance fixture from solver-planning §51:
- Four candidates A/B/C/D with the exact interaction pattern described (A×B conflict, C requires A, D semantically interacts with C).
- CP-SAT selection strictly dominates greedy by the cost model.
- Z3 rejects at least one superficially attractive but semantically invalid combination.
- Learned conflict triggers replanning.
- Final plan passes independent IR verification.
- Same input → same output across repeated runs.
- Solver timeout → valid unoptimized IR (fallback).
- Brute-force agrees with hybrid optimum.

---

## 10. Phases 12–16 — Zero-Copy Subsystem

**Design:** `docs/design/component-opt-zero-copy.md` (§1–§51).
**Lives in:** `component-middle` (IR extensions), `component-opt` (passes).
**Depends on:** Phases 4, 5, 7.

### Phase 12 — Zero-Copy Infrastructure + Adapter Elim + Virtualization

- **12.1 Semantic infrastructure in CEIR**: `ValueIdentity`, `Representation` (Scalar / Canonical / Native / HostResource / SharedMemory / Virtual), `Transport` (Direct / CanonicalAbi / Borrow / Move / HostHandle / SharedRegion / Materialize), `Region`, `Ownership` lattice, `AccessMode`, explicit `materialize.canonical` operation.
- **12.2 Boundary classification** on every connection: `Logical / Dynamic / Isolation / Capability / Observability / External`.
- **12.3 Ownership + escape + mutation + lifetime analyses** (`component-opt/src/analysis/ownership.rs` et al.).
- **12.4 Canonical adapter elimination (full)** — lift/lower fusion with layout proof.
- **12.5 Aggregate scalar replacement** — records / tuples remain SSA across logical boundaries.
- **12.6 Variant / option / result virtualization** — `VirtualVariant { discriminant, payload }` kept virtual until a consumer forces materialization.
- **12.7 Legality API** — `can_forward`, `can_borrow`, `can_elide_materialization`, `can_share_representation` with structured `Forwardability::No(reason)` blockers.

### Phase 13 — Host-Resource Propagation

- **13.1 HostResource representation + handle propagation**.
- **13.2 Borrowed / owned host buffer semantics with capability-preserving access rights**.
- **13.3 Late guest materialization** — insert `materialize.canonical` at the latest legal use site.
- **13.4 Real-workload fixtures** — SQLite query, DuckDB page read, Zenoh pub/sub, filesystem block read, imaging pipeline.

### Phase 14 — Transitive Representation Flow

- **14.1 RepresentationFlowGraph** — per semantic object, across the full composed pipeline.
- **14.2 Deterministic representation selection** — initial heuristic: pick the representation that minimizes conversion count along the hottest path (frequency = 1 for Phase 14).
- **14.3 Cost-based selection** — plug the Phase 5 cost model.

### Phase 15 — Shared-Region Support

- **15.1 `SharedRegion` as a candidate representation** — only when the execution environment declares shared memory is legal.
- **15.2 Access permission model** — read-only vs read-write regions, independent per consumer.
- **15.3 Lifetime + synchronization enforcement** — regions carry a lifetime class; the verifier rejects a plan that lets a borrow outlive its region.
- **15.4 Guest-access validation** — the backend emits the right wasm `memory` imports / instance arguments.

### Phase 16 — PGO + Solver-Assisted Representation Selection

- **16.1 Runtime profile ingestion** — accept a `profile.json` emitted by instrumentation.
- **16.2 Frequency propagation** through the call graph.
- **16.3 Solver formulation** — representation choices become CP-SAT alternative-strategy constraints; conversion costs are integer edge costs; feed into the Phase 8–11 hybrid planner.
- **16.4 Target cost models** — x86-64, ARM64, browser (JS Promise Integration), Wasmtime, WasmOS node. Discovery stays target-agnostic; planner picks target-specific weights.

### Acceptance for Phases 12–16

The acceptance set from zero-copy §50 plus concrete measurement:
- Scalar WIT call compiles to the same calling sequence as an equivalent direct call where semantics permit.
- Small WIT record passed between statically composed components does not materialize to memory.
- Large buffer `A→B→C→D` where B/C only inspect-forward performs **at most one** bulk transfer.
- Host-backed resource survives multiple WIT boundaries without payload copy.
- Capability/isolation boundary remains semantically intact (differential capability test).
- Disabling optimization produces equivalent observable behavior (canonical-ABI oracle).
- `component-opt --remarks` explains successes and rejections.
- Measured: ≥50% reduction in `bytes_copied` on the bulk-data fixture suite; ≥80% reduction in `canonical_lifts_eliminated / canonical_lifts_total` on the scalar/record fixture suite.

---

## 11. Phase 17 — Infrastructure (Cross-Cutting)

**Design:** §51–§55 original architecture.
**Lives in:** workspace-wide + `component-opt`.
**Depends on:** continuously; implement incrementally as each dependent phase lands.

### Slices

- **17.1 Serializable binary IR** — stable binary format for `Program` so caches and remote compilation are possible.
- **17.2 Region-level caching** — content-addressed by the Phase 11 cache key.
- **17.3 Parallel analysis + parallel pass execution** — rayon or tokio; mandatory determinism preserved via per-region seeds.
- **17.4 Differential canonical-ABI oracle (full harness)** — spawn Wasmtime, run optimized vs unoptimized component against the same input vector corpus, compare return values + traps + resource state + capability decisions.
- **17.5 `wasm-smith` fuzzing harness** — generate ~500 synthetic components; smoke test `decode → verify → emit → validate` + `-O2 decode → emit → validate`.
- **17.6 Property-based tests** for every analysis — ownership, escape, lifetime, mutation.

### Acceptance

- `cargo test --workspace` under a nightly fuzz budget of 60 s per harness passes with no finding at `-O2`.
- CI runs the oracle on every PR touching `component-middle`, `component-opt`, `component-backend`.

---

## 12. Phase 18 — Migration + Retirement of `wasmos-component-opt`

**Depends on:** Phases 2, 4, 5, 7 (feature parity floor); Phases 8–11 and 12–16 are optional for migration.

### Scope

Replace `wasmos-component-opt` consumers with `wasmos-componentc` + the new crates, then remove the old crate.

### Slices

- **18.1 Feature parity audit** — enumerate every current `wasmos-component-opt` CLI flag + API entry; map each to the new path or justify its removal.
- **18.2 CLI shim** — optional thin `wasmos-component-opt`-named binary that re-dispatches to `wasmos-componentc`, so downstream scripts keep working through a deprecation window.
- **18.3 Downstream migration** — update any workspace crate that path-depends on `wasmos-component-opt`.
- **18.4 Removal** — delete `crates/wasmos-component-opt/`; update workspace manifest.

### Acceptance

- No workspace crate references `wasmos-component-opt`.
- Every downstream pipeline that previously used it (CI, release scripts, `wasmos-compose` integration) now uses `wasmos-componentc` and produces equivalent or improved output.
- Full regression suite green.

---

## 13. Dependency graph (phase ordering)

```
             Phase 1 (DONE)
                   │
            ┌──────┴──────┐
            ▼             ▼
         Phase 2       Phase 6 (WIT)
            │             │
      ┌─────┴─────┐       │
      ▼           ▼       │
   Phase 3     Phase 4 ◄──┘
                   │
            ┌──────┼──────┐
            ▼      ▼      ▼
         Phase 5 Phase 7  (Phase 17 cross-cutting)
            │      │
            │  ┌───┴───────┐
            │  ▼           ▼
            │ Phase 8   Phase 12
            │  │           │
            │ Phase 9   Phase 13
            │  │           │
            │ Phase 10  Phase 14
            │  │           │
            │ Phase 11  Phase 15
            │              │
            │           Phase 16 ◄── (uses Phase 11)
            │
            └────► Phase 18 (migration; triggered after 5 + 7)
```

Phase 17 (infrastructure) runs continuously; its slices land into whichever earlier phase first needs them.

Phase 18 can start once Phases 2, 4, 5, 7 give feature parity; solver (8–11) and zero-copy (12–16) are additive improvements that do not block migration.

---

## 14. Milestones

| Milestone | Phases | What it unlocks |
|---|---|---|
| **M1 — Round-trip** | 2 | `.wasm → CSIR → .wasm` validator-clean round-trip |
| **M2 — Composition** | 3 | WAC + programmatic composition on the new path |
| **M3 — Deterministic optimizer** | 4, 5 | `-O2` baseline measurable improvement |
| **M4 — WIT ingestion** | 6 | Standalone WIT package to CSIR |
| **M5 — Authority-safe** | 7 | Capability minimization + authority-preservation hard constraint |
| **M6 — Legacy retirement** | 18 | `wasmos-component-opt` removed |
| **M7 — Solver-guided** | 8–11 | Z3 + CP-SAT hybrid planner producing provably-legal interacting optimization plans |
| **M8 — Zero-copy baseline** | 12, 13 | Host-backed bulk data flows through multiple WIT boundaries with ≤1 copy |
| **M9 — Zero-copy transitive** | 14, 15 | Representation-flow optimization + shared regions |
| **M10 — PGO** | 16 | Profile-guided solver-assisted representation selection |

M1–M6 is the "replace the existing optimizer" arc. M7–M10 is the "exceed what the existing optimizer could ever do" arc.

---

## 15. Risk register

| Risk | Mitigation |
|---|---|
| CEIR data model proves inadequate for a WASI 0.3 construct we haven't anticipated | §34 `TargetFeatures::CUSTOM_SECTIONS` + unknown-section opaque capture already in CSIR; CEIR must mirror. Add fixtures per new feature as they land in the Component Model spec. |
| Solver dependency (Z3, CP-SAT) complicates distribution | Both are optional; Phase 4+5 ship a greedy baseline that works without either. `PlanningMode::Solver` is strictly opt-in. Both solvers live as sibling wasm components (`~/git/z3-wasm/`, `~/git/or-tools-wasm/`) that WasmOS artifact-caches fetch at deployment time, exactly as FC-0032 §60 does for Z3 — keeps the heavy upstream C++ dep graphs off the wasmos workspace. |
| Determinism regression from parallel passes | Per-region seeds; serialize candidate IDs; deterministic tie-break; CI reproducibility check that compares two runs of the full corpus. |
| Zero-copy transformation introduces a memory-safety bug | Differential canonical-ABI oracle (17.4) is mandatory for every zero-copy pass; `--verify-each` catches the structural ones; `Forwardability::No(reason)` makes rejection the default. |
| Capability widening sneaks past the authority analysis | Pass manager rejects any plan whose composed `AuthorityEffect` introduces a capability not present on the input. Enforced structurally, not as a cost. |
| Migration breaks a downstream consumer | Phase 18.2 CLI shim; deprecation window; parity audit before removal. |
| Solver timeout in production builds | `PlanningMode::None → Greedy → Solver` fallback ladder; `-O0/O1` never invokes the solver; `-O2` time-boxes aggressively; `-O3` is for offline builds only. |

---

## 16. Non-goals (restated)

- No new WIT syntax, no new WAC syntax.
- No replacement of `wasmparser`, `wit-parser`, `wasm-encoder`, `wac-parser`.
- No core-Wasm instruction-level optimization — the Component Model is the altitude.
- No proof-carrying code; the `SemanticCertificate` is for reproducibility, not formal verification.
- No modification of the pinned tegmentum `wasmparser` fork unless a Component Model spec change requires it.
- No fiji-specific concepts in `component-ir` / `component-middle` / `component-backend` / `component-opt` / `component-compose`. WasmOS-specific concepts live in `wasmos-component` only.

---

## 17. What to do next

The next concrete work is **Phase 2.1 — CEIR data model**. Deliverables for that single slice:

- `crates/component-middle/` scaffolded in the workspace glob.
- `component-middle/src/ceir/` with `Op`, `OpKind`, `OpId`, `BlockId`, `OpArena`, `CanonicalOptionBundle`.
- Unit tests covering: arena insertion-order; typed op-id newtype safety; deterministic iteration.
- No `component-middle` dependency on `component-frontend`.

Then 2.2 (lowering) immediately follows, with the Phase 1 corpus as the lowering acceptance set (every CSIR port that currently prints must lower to a CEIR op list that round-trips through 2.3 + 2.4).

Everything after 2.1 is sequenced per §13 (dependency graph).
