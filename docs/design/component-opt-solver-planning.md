# Solver-Guided Optimization for Component IR

**Status:** Design (addendum to the Component-Opt Compiler Architecture)
**Target:** `wasmos-componentc` planner (Phase 4+; Phase 1 CSIR foundation is landed in `crates/component-ir`, `crates/component-frontend`, `crates/wasmos-componentc`).
**Relates to:** CEIR lowering (Phase 2), composition (Phase 3), pass/analysis manager (Phase 4), optimization families (Phase 5+).

---

## 1. Purpose

Extend the Component IR optimization framework with **solver-guided global optimization** using:

- **Z3** for semantic satisfiability, implication, equivalence, and legality reasoning.
- **OR-Tools CP-SAT** for selecting an optimal combination of interacting transformations.
- Existing deterministic compiler passes for transformations that do not require global reasoning.

The solver layer does **not** replace the optimization pipeline. It augments it where optimization decisions interact strongly enough that greedy pass ordering becomes inadequate.

The intended architecture is:

```text
Component IR
    │
    ▼
Canonicalization
    │
    ▼
Analysis
    │
    ▼
Opportunity Discovery
    │
    ▼
Optimization Model
    │
    ├─────────────► Z3 semantic reasoning
    │
    ▼
Discrete Planning Model
    │
    ▼
OR-Tools CP-SAT
    │
    ▼
Optimization Plan
    │
    ▼
Plan Verification
    │
    ▼
Transactional Rewrite
    │
    ▼
Canonicalization / DCE
    │
    └─────────────── iterate
```

The fundamental separation is:

> **Passes discover what could be done. Z3 reasons about what is semantically permissible. CP-SAT decides which permissible combination should be done. The compiler remains responsible for proving the resulting IR valid.**

Z3 natively supports satisfiability over richer theories and optimization objectives, including lexicographic, Pareto, and independent objectives. CP-SAT is especially appropriate for the planner because our selection problem should consist predominantly of Boolean transformation decisions and bounded integer costs; OR-Tools explicitly positions CP-SAT well for Boolean-heavy integer optimization.

---

## 2. Design principles

### 2.1 Solvers advise; the compiler owns correctness

A solver result must never be trusted merely because the solver returned `SAT`, `FEASIBLE`, or `OPTIMAL`.

The compiler independently verifies:

```text
Original IR
    +
OptimizationPlan
    ↓
PlanVerifier
    ↓
Transactional rewrite
    ↓
IR verifier
```

A solver bug, encoding bug, timeout, unsupported construct, or stale analysis therefore cannot silently generate invalid Component IR.

### 2.2 Solver use is optional

Compilation must succeed without either solver.

Conceptually:

```rust
pub enum PlanningMode {
    None,
    Greedy,
    Solver,
}
```

`None` still runs deterministic optimization passes.

`Greedy` uses the same opportunity representation but selects candidates heuristically.

`Solver` invokes solver-backed planning.

Therefore:

```text
solver unavailable
solver timeout
solver UNKNOWN
model too large
unsupported constraint
```

means:

```text
fall back
```

not:

```text
compilation fails
```

unless an explicit diagnostic/development mode requests failure.

### 2.3 Do not encode ordinary compiler work into SMT

We should not ask Z3 whether:

```text
1 + 1 = 2
```

and we should not ask CP-SAT whether an obviously dead component should disappear.

Cheap deterministic transformations stay cheap and deterministic.

Solver invocation is reserved for **interacting decisions**.

### 2.4 One solver-independent model

Neither Z3 nor OR-Tools types should leak into optimization passes.

The compiler defines its own:

```text
OptimizationModel
Constraint
DecisionVariable
Objective
OptimizationPlan
```

and solver adapters lower that representation.

This gives us:

```text
OptimizationModel
    ├── GreedyBackend
    ├── Z3Backend
    ├── CpSatBackend
    └── HybridBackend
```

without coupling the optimizer architecture to either library.

---

## 3. Optimization Opportunity IR

Introduce an intermediate representation between analysis and planning.

Call it provisionally:

```rust
OptimizationModel
```

or, internally:

```text
OIR — Optimization IR
```

This is distinct from Component IR.

Component IR describes the program.

Optimization IR describes **possible futures of the program**.

A basic candidate:

```rust
pub struct Candidate {
    pub id: CandidateId,
    pub kind: CandidateKind,

    pub subject: Subject,

    pub preconditions: Vec<Predicate>,
    pub effects: Vec<Effect>,

    pub requires: Vec<CandidateId>,
    pub conflicts: Vec<CandidateId>,

    pub semantic_constraints: Vec<SemanticConstraint>,

    pub cost: CostDelta,

    pub proof_obligations: Vec<ProofObligation>,
}
```

Example:

```rust
Candidate {
    id: c17,

    kind: CandidateKind::AdapterFusion {
        first: adapter_3,
        second: adapter_4,
    },

    preconditions: vec![
        Predicate::Adjacent(adapter_3, adapter_4),
    ],

    effects: vec![
        Effect::RemoveBoundary(boundary_7),
        Effect::RemoveAdapter(adapter_4),
    ],

    requires: vec![],

    conflicts: vec![c21],

    semantic_constraints: vec![
        SemanticConstraint::AbiCompatible(...),
        SemanticConstraint::ResourceSemanticsPreserved(...),
    ],

    cost: CostDelta {
        runtime: -40,
        size: -128,
        allocations: -1,
        boundaries: -1,
        startup: -2,
    },

    proof_obligations: ...
}
```

Candidate discovery does **not** mean candidate selection.

That distinction is essential.

---

## 4. Decision variables

Each selectable candidate receives a Boolean decision variable:

$x_i \in \{0,1\}$

where:

```text
x_i = 1 → apply transformation i
```

Example:

```text
x_fuse_12
x_inline_7
x_specialize_31
x_eliminate_14
```

Some optimization decisions require finite alternatives rather than independent Booleans.

For example:

```text
adapter strategy =
    shared
    specialized
    fused
    retained
```

Represent these either as a bounded integer or one-hot Booleans:

$x_{shared} + x_{specialized} + x_{fused} + x_{retained}=1$

Prefer Booleans in the initial implementation because most Component IR transformation decisions naturally map to them and CP-SAT is particularly suitable for Boolean-heavy models.

---

## 5. Constraint model

The optimizer should have a small solver-independent constraint language.

For example:

```rust
pub enum Constraint {
    Implies(DecisionExpr, DecisionExpr),
    Excludes(DecisionExpr, DecisionExpr),

    ExactlyOne(Vec<DecisionVar>),
    AtMostOne(Vec<DecisionVar>),
    AtLeastOne(Vec<DecisionVar>),

    Linear(LinearConstraint),

    Semantic(SemanticConstraint),
}
```

And:

```rust
pub enum DecisionExpr {
    Var(DecisionVar),
    Not(Box<DecisionExpr>),
    And(Vec<DecisionExpr>),
    Or(Vec<DecisionExpr>),
}
```

Do not attempt to reproduce SMT-LIB.

The language should describe **compiler optimization concepts**, not general mathematical logic.

---

## 6. Basic dependency constraints

If optimization B requires A:

$x_B \Rightarrow x_A$

equivalently:

$x_B \le x_A$

Example:

```text
specialize adapter
    requires
inline known callee
```

becomes:

```text
specialize → inline
```

---

## 7. Conflict constraints

If A and B rewrite overlapping IR incompatibly:

$x_A+x_B\le1$

Example:

```text
fuse adapter X
```

versus:

```text
specialize adapter X independently
```

These candidates can coexist only if their rewrite definitions explicitly support composition.

Otherwise:

```rust
Constraint::Excludes(fuse_x, specialize_x)
```

---

## 8. Alternative strategies

Some transformations have multiple implementations:

```text
retain generic adapter
specialize adapter
inline adapter
fuse adapter
```

Represent:

$x_r+x_s+x_i+x_f=1$

This turns optimization from independent yes/no choices into **strategy selection**.

That will likely become one of the most valuable uses of CP-SAT.

---

## 9. Resource constraints

The planner can enforce budgets.

For code size:

$\sum_i size_i x_i \le sizeBudget$

Likewise:

```text
compile-time budget
memory-growth budget
specialization budget
generated-function budget
```

This allows aggressive specialization without uncontrolled code explosion.

---

## 10. Capability constraints

This is where Z3 becomes particularly valuable to WasmOS.

A transformation must not accidentally widen authority.

For a transformed subject $S'$:

$Authority(S') \subseteq AllowedAuthority(S)$

Candidate transformations should carry authority effects:

```rust
pub enum AuthorityEffect {
    Preserve,
    Remove(CapabilitySet),
    Introduce(CapabilitySet),
    Merge(Vec<AuthorityDomain>),
}
```

Consider:

```text
Component A:
    network

Component B:
    filesystem

A → B
```

Inlining B into A could accidentally produce:

```text
A':
    network + filesystem
```

The transformation is legal only if the resulting authority topology satisfies the original policy.

This must be a **hard semantic constraint**, never merely an optimization penalty.

---

## 11. Resource and ownership semantics

Component Model resources introduce another natural SMT domain.

Potential transformations can affect:

```text
resource creation
ownership
borrowing
aliasing
drop ordering
resource tables
canonical lift/lower
```

Represent facts symbolically:

```text
owns(A, R)
borrows(B, R)
drops(C, R)
precedes(A, B)
same_resource(R1, R2)
```

Then transformations introduce constraints over those relationships.

Example:

```text
fuse(A, B)
    →
resource_lifetime_preserved(A, B)
```

Initially, avoid building a general ownership theorem prover.

Instead, expose narrowly defined predicates corresponding to Component Model invariants.

---

## 12. Z3's role

Z3 should initially be used for four things.

### Semantic feasibility

Ask:

```text
Can this proposed combination of transformations exist while satisfying all semantic invariants?
```

### Implication

Ask whether analysis facts imply a transformation precondition.

Conceptually:

$Facts \models Precondition$

by testing:

$Facts \land \neg Precondition$

for unsatisfiability.

### Equivalence obligations

For narrowly modeled transformations:

```text
before semantics == after semantics
```

can sometimes be reduced to an SMT obligation.

This should be introduced cautiously and only where our semantic encoding is sufficiently complete.

### Conflict explanation

Unsat cores can eventually give us useful diagnostics such as:

```text
fusion candidate C31 rejected because:
    C31 requires capability merge
    capability merge violates authority constraint A17
```

Z3 supports unsat-core generation in appropriate solver configurations, making this a useful later diagnostic capability.

---

## 13. What Z3 should NOT do initially

Do not make Z3 our primary cost optimizer.

Z3 itself can optimize numeric objectives and supports multiple-objective strategies.

Nevertheless, we have a cleaner division:

```text
Z3
    semantic logic

CP-SAT
    combinatorial planning
```

This is architectural rather than a statement that Z3 cannot perform optimization.

Keeping the roles separate also gives us a useful cross-checking mechanism.

---

## 14. OR-Tools CP-SAT's role

CP-SAT receives the discrete optimization problem:

```text
candidate variables
dependencies
conflicts
alternatives
budgets
cost estimates
semantic constraints that can be safely projected
```

and selects a plan maximizing our objective.

CP-SAT works over integer models, so costs must be represented as scaled integers rather than floating-point coefficients.

This is desirable anyway.

Use:

```rust
pub type Cost = i64;
```

rather than floating-point weights.

---

## 15. Cost vector

Do not immediately collapse optimization quality into one arbitrary scalar.

Represent:

```rust
pub struct CostVector {
    pub latency: i64,
    pub throughput: i64,
    pub startup: i64,
    pub code_size: i64,
    pub memory: i64,
    pub allocations: i64,
    pub boundary_crossings: i64,
    pub canonical_abi_ops: i64,
    pub indirect_calls: i64,
    pub compile_cost: i64,
}
```

Candidate effects contain deltas:

```rust
CostDelta {
    latency: -40,
    code_size: +320,
    allocations: -2,
    boundary_crossings: -1,
    ...
}
```

Negative means improvement for metrics represented as costs.

---

## 16. Optimization profiles

Define explicit optimization profiles:

```text
-O0
-O1
-O2
-O3
-Oz

--optimize=latency
--optimize=throughput
--optimize=startup
--optimize=size
--optimize=balanced
```

Each profile defines:

```rust
pub struct OptimizationProfile {
    pub weights: CostWeights,
    pub budgets: ResourceBudgets,
    pub solver_budget: SolverBudget,
    pub enabled_families: OptimizationFamilies,
}
```

Example latency profile:

```text
boundary crossing      100
canonical ABI op        80
allocation              50
indirect call           25
code-size growth         2
compile cost             1
```

Size:

```text
generated bytes        100
duplicated adapter      80
specialization          40
boundary crossing        5
```

These numbers must eventually come from measurement rather than aesthetics.

---

## 17. Lexicographic objectives

For important invariants, weighted sums are insufficient.

For example:

```text
1. Never violate semantics.
2. Never exceed hard code-size budget.
3. Minimize runtime cost.
4. Minimize size among equal-runtime plans.
5. Minimize transformation count among equivalent plans.
```

Semantic correctness belongs in hard constraints.

For optimization priorities, implement lexicographic solving where needed.

The final tie-breaker should always be deterministic.

For example:

```text
minimize stable_plan_rank
```

based on stable CandidateIds.

---

## 18. Semantic projection

The most subtle part of the architecture is the boundary between Z3 and CP-SAT.

Some constraints are directly representable in CP-SAT:

```text
A requires B
A excludes C
exactly one of X/Y/Z
size <= budget
```

Others are not naturally representable:

```text
resource semantics preserved
capability expression implies authority policy
type-level relation holds
```

Therefore classify constraints:

```rust
pub enum ConstraintClass {
    Discrete,
    Semantic,
    ProjectableSemantic,
}
```

`Discrete` goes directly to CP-SAT.

`Semantic` remains Z3-owned.

`ProjectableSemantic` can be converted into finite clauses after semantic analysis.

Example:

Z3 determines:

```text
A + B is impossible
A + C is legal
B + C is legal
```

We can project:

$\neg A \lor \neg B$

into CP-SAT.

This is essentially semantic conflict learning.

---

## 19. Lazy semantic refinement

Do **not** attempt to enumerate every possible semantic interaction before calling CP-SAT.

Use an iterative refinement architecture:

```text
build coarse CP-SAT model
        ↓
solve
        ↓
candidate plan P
        ↓
Z3 semantic validation
        ↓
      valid?
      /   \
    yes    no
     │      │
     │    derive blocking constraint
     │      │
     │      └──────► CP-SAT
     │
     ▼
OptimizationPlan
```

This is analogous in spirit to lazy constraint generation.

Suppose CP-SAT selects:

```text
A B C D
```

Z3 finds:

```text
A ∧ C ∧ D
```

semantically impossible.

Add a blocking constraint:

$\neg A \lor\neg C\lor\neg D$

and solve again.

Even better, if Z3 can identify a smaller conflicting subset:

```text
A ∧ D
```

learn:

$\neg A\lor\neg D$

This prevents unnecessarily excluding good plans.

---

## 20. Hybrid planning algorithm

The core planner should therefore look conceptually like:

```rust
fn plan(model: &OptimizationModel) -> PlanningResult {
    let mut cp = lower_discrete_model(model)?;

    for iteration in 0..MAX_REFINEMENTS {
        let candidate = cp.solve()?;

        match semantic_checker.check(&candidate) {
            SemanticResult::Valid(proof) => {
                return PlanningResult::Plan(
                    build_plan(candidate, proof)
                );
            }

            SemanticResult::Invalid(conflict) => {
                cp.add_constraint(
                    conflict.to_blocking_clause()
                );
            }

            SemanticResult::Unknown(reason) => {
                return fallback(reason);
            }
        }
    }

    fallback(RefinementLimit)
}
```

This should be the long-term target architecture.

---

## 21. Optimization plan

The solver does not directly mutate Component IR.

It produces:

```rust
pub struct OptimizationPlan {
    pub input_fingerprint: IrFingerprint,

    pub selected: Vec<CandidateId>,
    pub rejected: Vec<CandidateDisposition>,

    pub objective: ObjectiveValue,

    pub semantic_certificate: SemanticCertificate,

    pub solver_metadata: SolverMetadata,
}
```

The fingerprint prevents applying a plan to IR that has changed since analysis.

---

## 22. Rewrite scheduling

Selected candidates still need an execution order.

Build a rewrite dependency graph:

```text
Candidate A
    ↓
Candidate B
    ↓
Candidate C
```

Then topologically schedule them.

If selected candidates unexpectedly produce a cycle:

```text
planner/model bug
```

Reject the plan.

Candidate transformations should expose:

```rust
reads()
writes()
creates()
deletes()
requires_after()
requires_before()
```

The scheduler can derive most ordering constraints automatically.

---

## 23. Transactional application

Apply plans transactionally.

Conceptually:

```text
snapshot / persistent IR
        ↓
apply plan
        ↓
verify
      /     \
   valid    invalid
     │         │
 commit     discard
```

Never leave the compiler IR partially transformed after a failed solver plan.

With immutable/persistent IR structures this becomes particularly straightforward.

---

## 24. Post-plan verification

After rewriting, rerun the existing Component IR verifier.

Check at minimum:

```text
type validity
interface validity
component composition validity
resource validity
canonical ABI validity
capability validity
reference integrity
graph integrity
```

Also verify every declared candidate postcondition.

This provides defense in depth:

```text
solver model
    ↓
semantic checker
    ↓
rewrite
    ↓
IR verifier
```

---

## 25. Fixed-point optimization

One solver invocation is insufficient because transformations expose new transformations.

The outer pipeline should be:

```text
canonicalize

for round in 0..MAX_ROUNDS {
    analyses = analyze(IR)

    opportunities =
        discover(IR, analyses)

    if opportunities.empty():
        break

    plan =
        planner.solve(opportunities)

    if plan.empty():
        break

    IR =
        apply(plan)

    canonicalize(IR)
    dce(IR)
    verify(IR)

    if fingerprint(IR) unchanged:
        break
}
```

This directly handles the interacting-pass problem.

A transformation in round 1 may expose a candidate that literally could not be represented before round 1.

---

## 26. Convergence

Require every optimization round to satisfy a monotonic progress criterion.

For example:

```text
objective improves
OR
canonical complexity decreases
```

Never iterate merely because the IR changed.

Maintain:

```rust
OptimizationHistory {
    ir_fingerprints,
    objective_values,
    selected_candidate_sets,
}
```

If a previous fingerprint recurs:

```text
optimization cycle detected
```

Terminate and emit a diagnostic in debug mode.

---

## 27. Solver budgets

Solver time must be explicitly bounded.

Z3 supports resource and timeout controls. CP-SAT likewise distinguishes `FEASIBLE` from `OPTIMAL` and can return `UNKNOWN` when limits terminate search.

Define:

```rust
pub struct SolverBudget {
    pub z3_timeout_ms: u64,
    pub cpsat_timeout_ms: u64,
    pub max_refinements: usize,
    pub max_candidates: usize,
    pub max_constraints: usize,
}
```

Possible defaults:

```text
-O1:
    no global solver

-O2:
    25 ms / optimization region

-O3:
    100 ms / region

offline:
    5 s or configurable
```

Those numbers are starting hypotheses only and should be benchmark-driven.

---

## 28. Regional solving

Do not initially feed an entire enormous application into one solver model.

Partition the Component IR optimization graph into **optimization regions**.

Natural boundaries include:

```text
connected component
component instance subtree
adapter chain
capability domain
strongly connected region
export reachability region
```

Then solve independently where independence can be established.

Only merge regions when candidates cross their boundaries.

This should dramatically reduce combinatorial complexity.

---

## 29. Incremental solving

Both analysis and solver models will often differ only slightly between optimization rounds.

Design for incremental solving even if the first implementation rebuilds models.

The abstraction should support:

```text
push constraints
solve
learn conflict
solve
pop
```

without forcing a particular solver API into compiler code.

---

## 30. Determinism

Compiler output should be reproducible.

Require:

```text
stable candidate IDs
stable variable creation order
stable constraint order
stable objective coefficients
fixed solver seed where supported
deterministic final tie-breaking
```

If multiple plans have identical objective values, canonicalize selection using CandidateId ordering or a secondary objective.

Do not rely on whichever model the solver happens to return.

---

## 31. Explainability

Every solver-selected optimization should be inspectable.

Add:

```text
component-opt --explain
```

Example output:

```text
Optimization region 14

Selected:
  C17 fuse adapter#4 + adapter#5
      removes 1 canonical ABI boundary
      estimated latency delta: -42
      estimated size delta: -96

  C23 specialize interface#8
      enabled by C17
      estimated indirect calls: -3

Rejected:
  C31 inline component#7
      conflicts with C23
      alternative plan cost +18

  C44 fuse component#7/#9
      semantic conflict:
      authority widening: filesystem
```

This will be invaluable when cost models behave strangely.

---

## 32. Solver model dumping

Support:

```text
--dump-opt-model
--dump-z3
--dump-cpsat
--dump-opt-plan
```

For Z3, emit SMT-LIB where practical.

For CP-SAT, emit the serialized/model diagnostic representation.

Also provide our own stable textual OIR:

```text
candidate C17 = fuse(adapter4, adapter5)

requires:
    C11

conflicts:
    C22
    C31

cost:
    latency = -42
    size = -96

semantic:
    preserve(resource R4)
    authority(result) <= authority(input)
```

Our representation should be the primary debugging artifact because it remains stable if solver backends change.

---

## 33. Differential solver testing

Because we have two solvers, exploit them.

For small models:

```text
CP-SAT plan
    ↓
check assignment in Z3
```

and, where the complete optimization model is expressible in Z3:

```text
Z3 Optimize
    vs
CP-SAT
```

Compare objective values.

Z3 supports optimization directly, so it can serve as an excellent test oracle for small discrete models even though CP-SAT remains the production planner.

This gives us unusually strong optimizer testing.

---

## 34. Exhaustive oracle

For tiny models, don't trust either solver.

Enumerate all plans.

For $N\leq20$, or some lower practical threshold:

```text
enumerate subsets
reject invalid
calculate objective
select optimum
```

Then assert:

```text
brute-force optimum
    ==
CP-SAT optimum
    ==
Z3 optimum
```

This should become part of the solver test suite.

---

## 35. Property-based testing

Generate random:

```text
candidates
dependencies
conflicts
costs
budgets
semantic relations
```

and verify:

```text
selected plan satisfies all hard constraints

no conflicting candidates coexist

all dependencies satisfied

objective matches brute force for small cases

application preserves IR validity

same input produces same plan
```

This is exactly the sort of optimizer where property testing will find bugs humans will not.

---

## 36. Metamorphic testing

Also test transformations of the optimization problem itself.

Adding an impossible candidate must not alter the optimum.

Adding a dominated candidate should not worsen the optimum.

Renaming CandidateIds must not change semantic selection except deterministic tie-breaking.

Increasing a candidate's cost should never make it more attractive under the same profile.

Relaxing a constraint cannot make the optimum worse.

These are powerful solver-integration invariants.

---

## 37. Candidate dominance elimination

Before invoking CP-SAT, simplify the optimization model.

If:

```text
A and B have identical effects
```

but:

```text
cost(A) > cost(B)
```

and A provides no additional capability, then A is dominated.

Remove it.

Likewise propagate:

```text
forced candidates
impossible candidates
transitive dependencies
duplicate constraints
```

The optimizer should optimize the optimization problem before solving it.

---

## 38. Ordinary pass interaction

The final pipeline should have three classes of optimization.

```text
Class I
Deterministic canonical transformations

Class II
Local heuristic transformations

Class III
Global solver-planned transformations
```

Example:

```text
Component IR

    ↓

canonicalize
constant propagation
trivial adapter elimination
DCE

    ↓

analysis

    ↓

local cheap optimization

    ↓

opportunity discovery

    ↓

Z3 + CP-SAT planning

    ↓

global rewrites

    ↓

canonicalize
DCE

    ↓

repeat
```

Do not send something to the solver merely because we can.

---

## 39. Initial optimization families

Introduce solver planning against a deliberately small set first.

### Phase A

Implement:

```text
adapter fusion
component/interface specialization
component inlining
boundary elimination
shared-vs-specialized adapter selection
```

These have clear costs and interactions.

### Phase B

Add:

```text
resource representation optimization
canonical ABI strategy selection
cross-component constant propagation choices
code duplication versus indirection
```

### Phase C

Add:

```text
capability topology optimization
authority-domain fusion
component partitioning
placement
```

The last category could become extremely interesting for WasmOS, but it should come only after the basic planner is trustworthy.

---

## 40. Rust architecture

Structure the implementation approximately as:

```text
component-opt/
    src/
        opt/
            model/
                mod.rs
                candidate.rs
                constraint.rs
                objective.rs
                cost.rs

            discovery/
                adapter.rs
                inline.rs
                specialize.rs
                boundary.rs

            planner/
                mod.rs
                greedy.rs
                hybrid.rs

                z3/
                    mod.rs
                    lower.rs
                    semantic.rs
                    explain.rs

                cpsat/
                    mod.rs
                    lower.rs
                    solve.rs
                    explain.rs

            plan/
                mod.rs
                schedule.rs
                verify.rs
                apply.rs

            pipeline/
                mod.rs
                fixed_point.rs

            diagnostics/
                explain.rs
                dump.rs

            testing/
                exhaustive.rs
                differential.rs
                generators.rs
```

Critically:

```text
discovery/*
```

must know nothing about Z3 or OR-Tools.

---

## 41. API boundary

The central abstraction should look roughly like:

```rust
pub trait OptimizationPlanner {
    fn plan(
        &mut self,
        model: &OptimizationModel,
        profile: &OptimizationProfile,
        budget: &SolverBudget,
    ) -> Result<PlanningResult, PlanningError>;
}
```

Semantic checking:

```rust
pub trait SemanticChecker {
    fn check(
        &mut self,
        model: &OptimizationModel,
        selection: &CandidateSelection,
    ) -> SemanticResult;
}
```

Backends:

```text
GreedyPlanner

CpSatPlanner

HybridPlanner {
    cpsat: CpSatPlanner,
    semantics: Z3SemanticChecker,
}
```

The default solver configuration eventually becomes:

```text
HybridPlanner
```

---

## 42. Failure behavior

Define this now rather than after implementation.

### Z3 says UNSAT

Block the offending candidate combination and replan.

### Z3 says UNKNOWN

Reject the solver plan and fall back.

Do **not** interpret unknown as legal or illegal.

### CP-SAT says OPTIMAL

Use the plan after semantic and IR verification.

### CP-SAT says FEASIBLE

Use it if the optimization profile permits bounded-time non-optimal planning.

CP-SAT explicitly distinguishes feasible-but-not-proven-optimal solutions from optimal ones.

### CP-SAT says UNKNOWN

Fall back.

### CP-SAT says INFEASIBLE

If selecting zero optional candidates should always be legal, this probably indicates an optimizer model bug.

Emit a diagnostic and fall back.

### MODEL_INVALID

Compiler bug.

Surface loudly in development/testing builds; fall back safely in production compilation.

---

## 43. Never require optimization

An important invariant should be encoded into the model:

> **The empty optimization plan is always feasible unless the planner is being used for a mandatory lowering problem rather than optimization.**

This means optimization cannot make compilation impossible.

It also gives us a known baseline:

$Objective(empty)=0$

A solver plan should normally be accepted only when:

$Objective(plan) > Objective(empty)$

under the selected profile.

---

## 44. Planning versus lowering

Keep this distinction strict.

If the compiler **must** choose one of several representations in order to produce executable output, that's:

```text
lowering
```

not:

```text
optimization
```

We may eventually reuse the same solver infrastructure for lowering, placement, or composition planning, but those should be separate problem domains:

```text
Solver Infrastructure
        │
   ┌────┼────────┐
   ▼    ▼        ▼
 Opt   Lower   Placement
```

That prevents optimization machinery from quietly becoming required for compilation.

---

## 45. Cost-model calibration

Initially use static estimates.

But every selected optimization should expose measurable counters:

```text
boundaries removed
allocations removed
calls specialized
bytes added
adapters removed
canonical ABI operations removed
```

Then benchmark representative workloads.

Eventually derive:

$Cost(candidate,target)$

from target characteristics.

This naturally allows:

```text
x86-64 cost model
ARM64 cost model
browser cost model
Wasmtime cost model
WasmOS cost model
```

without changing candidate discovery.

---

## 46. Profile-guided extension

Later:

```text
runtime profiles
       ↓
edge frequencies
call frequencies
allocation frequencies
boundary frequencies
       ↓
OptimizationModel
```

Then:

$benefit_i = frequency_i \times estimatedSaving_i$

A boundary crossed ten million times becomes much more important than one crossed during initialization.

This is a much more promising direction than putting Metabolix into the compiler.

---

## 47. Security invariant

For WasmOS specifically, establish this as a hard architectural rule:

> **No optimization may increase observable authority merely to improve the objective function.**

Authority is not a cost.

It is not:

```text
filesystem capability = +100 penalty
```

It is:

```text
authority widening = forbidden
```

unless the source program/policy explicitly permits that authority equivalence.

This distinction needs to exist all the way down into OIR.

---

## 48. Proof artifacts

Have the system retain a lightweight explanation/certificate:

```rust
pub struct SemanticCertificate {
    pub checked_constraints: Vec<ConstraintId>,
    pub learned_constraints: Vec<LearnedConstraint>,
    pub model_hash: ModelHash,
    pub backend: SolverIdentity,
}
```

This isn't a formal proof certificate initially.

Its purpose is reproducibility:

```text
Why did the compiler believe this plan was legal?
```

That will matter when solver-guided transformations become sophisticated.

---

## 49. Caching

Optimization regions can be hashed:

$H(IRRegion, Analyses, Profile, CostModelVersion)$

Cache:

```text
OptimizationPlan
```

against that hash.

Include:

```text
compiler version
OIR version
cost-model version
target
optimization profile
semantic-model version
```

in the key.

Solver invocation can then disappear almost entirely for unchanged components.

---

## 50. Implementation sequence

Implement this in seven slices:

1. **Optimization IR** — CandidateId, Candidate, constraints, CostVector, OptimizationProfile; no solver.
2. **Greedy planner** — prove that discovery → model → plan → transactional rewrite works without solver dependencies.
3. **CP-SAT backend** — dependencies, conflicts, exactly-one strategies, budgets, integer objective, deterministic tie-breaking.
4. **Z3 semantic checker** — initially one genuinely semantic domain, preferably capability/authority preservation.
5. **Hybrid refinement** — CP-SAT proposes; Z3 validates; semantic conflicts become blocking clauses; repeat.
6. **Verification and diagnostics** — exhaustive oracle, differential Z3/CP-SAT tests, property tests, `--explain`, model dumps.
7. **Fixed-point pipeline** — reanalysis and repeated planning as transformations expose new opportunities.

Resist adding additional optimization families until Slice 7 is working end-to-end.

---

## 51. Acceptance criteria

The first production-worthy implementation should demonstrate a fixture where:

```text
A
B
C
D
```

are individually legal optimization candidates, but:

```text
A conflicts with B
C requires A
D interacts semantically with C
```

and where greedy selection produces a demonstrably inferior plan.

The system must show:

```text
CP-SAT finds globally superior selection

Z3 rejects at least one superficially attractive
but semantically invalid combination

the learned constraint causes replanning

the final plan passes independent IR verification

the same input produces the same output

solver timeout produces valid conventionally optimized IR

brute force agrees with solver optimum
on the reduced test problem
```

That fixture should remain permanently in the regression suite.

---

## 52. End-state architecture

The architecture targeted is ultimately:

```text
                       COMPONENT IR
                            │
                   ┌────────▼────────┐
                   │ Canonicalization │
                   └────────┬────────┘
                            │
                   ┌────────▼────────┐
                   │    Analyses      │
                   └────────┬────────┘
                            │
                   ┌────────▼─────────┐
                   │ Candidate         │
                   │ Discovery         │
                   └────────┬─────────┘
                            │
                  OPTIMIZATION IR
                            │
              ┌─────────────┴─────────────┐
              │                           │
       deterministic                 semantic
        constraints                  constraints
              │                           │
              ▼                           ▼
        ┌──────────┐                 ┌────────┐
        │ CP-SAT   │◄── learned ─────│   Z3   │
        │ planner  │    conflicts    │ checker│
        └────┬─────┘                 └───▲────┘
             │                           │
             └──── candidate plan ───────┘
                         │
                         ▼
                 verified selection
                         │
                ┌────────▼────────┐
                │ Plan Scheduler  │
                └────────┬────────┘
                         │
                ┌────────▼────────┐
                │ Transactional   │
                │ Rewrite         │
                └────────┬────────┘
                         │
                ┌────────▼────────┐
                │ IR Verification │
                └────────┬────────┘
                         │
                   canonicalize
                       + DCE
                         │
                         └──────────────► next round
```

The architectural payoff is larger than simply "using Z3 in a compiler." It gives Component IR a **declarative global optimization layer**.

Individual optimization implementations describe:

> Here is a transformation, here are its requirements, here are its effects, and here is its estimated cost.

They no longer need to decide:

> Should I run right now given everything every other optimization might subsequently do?

That responsibility belongs to the planner.

And the division between the two solvers is clean:

> **Z3 answers questions about meaning. CP-SAT answers questions about choice.**

That is the distinction to preserve even though there is deliberate overlap in what both engines are technically capable of doing.

For implementation, the most important thing is therefore **not to start by integrating Z3 or OR-Tools**. Start with the solver-independent Optimization IR and the greedy backend. Once that boundary is correct, Z3 and CP-SAT become replaceable execution engines underneath an optimization architecture we own.
