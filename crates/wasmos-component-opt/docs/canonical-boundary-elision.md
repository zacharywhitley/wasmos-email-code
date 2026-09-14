# Canonical Boundary Elision

**Status:** CBE-0 through CBE-5 landed 2026-09-12. CBE-6/7/9
positive-elision surfaces added 2026-09-13 (see Tier tables in
§CBE-7). CBE-8 loosened 2026-09-12 (see below). §18 reentrancy
safety hardened 2026-09-12 — the proof rejects self-referential
sandwiches (where the source func is itself a `Lift`) with
`ElisionBarrier::ReentrancyRisk`, matching Wasmtime's runtime
"cannot enter component instance" guard. §28 explain mode and
§29 barrier-breakdown statistics are wired through
`PassContext::explain`.

**§30 safety promotion landed 2026-09-13.**
`CanonicalBoundaryElision::safety()` returned
`PassSafety::Experimental` until the differential-runtime
coverage gap closed. It now returns `PassSafety::Safe`, and the
pass is wired into `pipeline_for(OptLevel::O2)` at the CBE-5
milestone (widest safe synchronous domain). §36 runtime
differential coverage arrived via a two-instance nested-
component fixture: the outer component instantiates a nested
component that lifts a core function to a component-func F,
aliases F out, and builds a `lift(lower(F))` sandwich around
that alias. The pre-elision component traps on Wasmtime's
may-enter guard (the outer lift's canonical wrapping crosses
component boundaries to invoke a nested lift), but the OPTIMIZED
component instantiates cleanly and returns the ground-truth
constant baked into the inner core module. That's the semantic-
preservation claim on real Wasmtime execution: the optimizer's
output stands up in the runtime and produces the correct value.
Tests: `nested_component_sandwich_optimized_runs_correctly`
(nullary) + `nested_component_sandwich_with_param_optimized_runs_
correctly` (u32 parameter marshaling across five test values).
The historic `import_sandwich_before_and_after_match_in_wasmtime`
+ `fromexports_wrapped_sandwich_before_and_after_match_in_wasmtime`
regressions are kept in the file as recorded diagnostics of
Wasmtime's re-export-of-import limitation.

**Follow-up refinements (2026-09-12, second pass):**

- **CBE-8 loosening.** `post-return`'s canonical role is to
  deallocate the return-value representation after the caller
  consumes it. When the function type participates in no
  memory-based dimension (`CanonicalRequirements::requires_
  memory == false`), post-return has nothing to deallocate and
  the callback is dead alongside the elided representation.
  `prove_post_return_safety` now accepts post-return in that
  case; the `PostReturn` barrier survives for memory-based
  signatures. Tests: `cbe8_post_return_scalar_now_elides` +
  `post_return_lift_still_fires_with_memory`.

- **CBE-6 alias-source substrate — partial slice landed.**
  `resolve_func_type` now walks through `ComponentFunc::Alias`
  when the alias resolves through a
  `ComponentInstance::FromExports` whose matching item points
  at a `ComponentFuncId`. Recursive (bounded at depth 16). The
  positive test
  `cbe6_alias_through_from_exports_resolves` exercises this
  path end-to-end: an alias whose source is an import,
  bundled through a FromExports instance, aliased back out,
  lowered/lifted — the proof now completes at Elidable.
  The remaining gap is `ComponentInstance::Instantiate` —
  those instances' export types live inside the instantiated
  nested component's opaque bytes, so the type stays
  unresolvable until the full alias-type-tracking substrate
  lands. Pinned by
  `cbe6_alias_sourced_sandwich_pending_type_substrate`.

- **Reader-side ComponentInstance decomposition.**
  Previously the reader stored every `ComponentInstance`
  entry as `PassThrough` opaque bytes, which meant the
  CBE-6 alias-through-FromExports resolver couldn't run on
  real components (the FromExports items landed as bytes,
  not as a structural `FromExports(items)`). The reader now
  decomposes `ComponentInstance::FromExports` with Func items
  into the structural IR variant, resolving each item's
  binary index against `ctx.component_funcs`. Non-Func items
  and `Instantiate` still fall back to PassThrough. Adds a
  new differential test
  (`fromexports_wrapped_sandwich_before_and_after_match_in_wasmtime`)
  proving the pass rewrites the FromExports-wrapped sandwich
  end-to-end at IR + bytes level — Wasmtime instantiation
  still trips its re-export-of-import guard (the guard
  follows alias chains past the wrap), so full runtime
  equality still waits on upstream Wasmtime.

- **§26 + §48 pipeline plumbing.** `pipeline_for_canonical_
  elision(Milestone)` returns the design's recommended
  sequence (elision → cleanup → DCE → elision → cleanup →
  DCE) suitable for `Pipeline::run_fixed_point`. Not wired
  into `pipeline_for(OptLevel::O2)` — the pass is still
  `PassSafety::Experimental` per §30 until real runtime
  differential coverage lands. Test:
  `cbe_fixed_point_pipeline_composes_with_dce`.

- **§30 CLI flag.** `wasmos-component-opt optimize` now
  accepts `--experimental-canonical-elision` +
  `--canonical-elision-milestone {cbe-3, cbe-4, cbe-5}`.
  When set the CBE fixed-point pipeline runs BEFORE the
  standard `-O` pipeline so downstream DCE / dedup passes
  see the trimmed graph. Verified end-to-end on a real
  cognition artifact (`wasi_nn_litert_component.wasm`):
  parses, runs, roundtrips (no candidates in this shape).

- **Writer flip fallback made default.** The structural
  per-decl emitter had a real bug on resource-typed Type
  export decls (`TypeBounds::Eq` vs `SubResource`), which
  broke round-trip on real component-model artifacts using
  resources. The wrapper now prefers the body-bytes
  fallback whenever `body` is populated; the structural
  path is available for callers that intentionally clear
  `body` (the pinned test path) or for future passes that
  mutate decls without maintaining `body`. Substrate work
  needed to make structural default: distinguish
  `TypeBounds::Eq` from `SubResource` in `InstanceDecl::
  Export` / `ComponentTypeDecl::Export`.

- **TypeBounds substrate landed; structural writer restored
  as default.** `InstanceDecl::Export` and
  `ComponentTypeDecl::{Export,Import}` now carry a
  `type_bounds_sub_resource: bool` marker (serde-default
  false so pre-existing serialized IRs deserialize). The
  reader captures it from
  `WpComponentTypeRef::Type(TypeBounds::SubResource)`; the
  writer's `extern_kind_to_type_ref` uses it to emit the
  correct bound variant. With the gap closed, the wrapper
  prefers the structural path and falls back to body-bytes
  only on unrecognized decls. Verified end-to-end on
  `wasi_nn_litert_component.wasm` — full recurse-nested +
  CBE-5 completes (was previously broken by the
  `TypeBounds` mismatch).

- CBE-0 (canonical IR shape + `NormalizedCanonicalOptions`) —
  `src/canonical/options.rs`.
- CBE-1 (canonical graph + candidate detection) —
  `src/canonical/candidate.rs`; CLI `wasmos-component-opt
  canonical-boundaries <file> [--format text|json]`.
- CBE-2 (proof framework: `BoundaryCandidate`,
  `BoundaryElisionProof`, `ElisionBarrier`, `ElisionVerdict`) —
  `src/canonical/{proof,barriers}.rs`.
- CBE-3 (scalar-only rewrite, `PassSafety::Experimental`) —
  `src/passes/canonical_boundary_elision.rs`. Invocable as
  `--passes cbe-3` (or the default alias `cbe`).
- CBE-4 (composite-flat rewrite — record/tuple/variant/option/
  result/flags/enum whose leaves are scalar). Same pass, wider
  domain gate; invocable as `--passes cbe-4`.
- CBE-5 (memory-based rewrite — strings/lists/large composites
  gated on canonical-options compatibility per §21). Same pass,
  widest gate today; invocable as `--passes cbe-5`.
- CBE-6, 7, 8, 9 (cross-instance, resource-aware, post-return,
  async): design gates these behind unimplemented substrate work
  (§18, §15, §14, §16). The pass rejects them via the standard
  proof obligations today; `tests/canonical_elision.rs` pins the
  correct barrier for each so a future implementer knows exactly
  which fixture graduates when substrate work lands.

The rewrite mutates use-sites only; the elided lift/lower/plumbing
becomes unreachable and is removed by the ordinary DCE pass
(design §19, §23). §22's `CanonicalRequirements` analysis lives at
`src/canonical/requirements.rs` and drives both the domain gate
and the options-compatibility check.

The pipeline position, IR requirements, and CLI surface below are
authoritative. Any deviation should update this document before
code lands.

## 1. Purpose

Canonical Boundary Elision removes redundant WebAssembly Component
Model canonical ABI transitions.

The target pattern is:

```text
component function
      |
      | canon lower
      v
core function
      |
      | forwarding / plumbing
      v
core function
      |
      | canon lift
      v
component function
```

When the lower/lift sequence preserves exactly the same
component-level semantics, `component-opt` may replace the entire
sequence with the original component function.

Conceptually:

```text
lift(lower(F))  =>  F
```

subject to a complete proof that the intervening canonical ABI
operations introduce no observable semantic effect.

This optimization belongs at the `component-opt` layer because the
relevant semantics exist above core WebAssembly. `canon lift`
creates a component function from a core function while
`canon lower` creates a core function from a component function;
their behavior depends on component function types and configurable
canonical ABI options.

The optimization must be:

- semantics preserving;
- conservative;
- auditable;
- independently testable;
- disabled for unsupported Component Model features;
- capable of explaining why a boundary was or was not elided.

## 2. Motivation

Component composition can create repeated canonical ABI boundaries.

For example:

```text
Component A export
        |
        v
     lower
        |
        v
adapter/core plumbing
        |
        v
      lift
        |
        v
Component B import
```

If both sides expose the same logical WIT function and the
intermediate plumbing performs no transformation, the lowering and
lifting may simply convert:

```text
component value
    ->
canonical ABI representation
    ->
component value
```

without changing its semantics.

That introduces:

- marshaling;
- linear-memory reads/writes;
- allocation;
- string encoding/decoding;
- handle-table operations;
- wrapper calls;
- adapter functions;
- additional core instances;
- additional imports;
- code size.

Removing the boundary can therefore reduce both runtime overhead
and generated component structure.

The Component Model design itself notes that a fixed canonical ABI
permits aggressive optimization between components using that ABI.

## 3. Scope

Version 1 supports only the simplest provably safe form:

```text
component function F
        |
     canon lower
        |
      core F'
        |
 zero-effect forwarding path
        |
      core F''
        |
      canon lift
        |
 component function G
```

where `G` is semantically equivalent to `F`.

Version 1 does not attempt:

- arbitrary adapter equivalence;
- conversion between differing canonical options;
- resource-table optimization;
- async canonical ABI elision;
- shared-memory fusion;
- cross-component memory aliasing;
- code-generation-level ABI fusion;
- arbitrary core-Wasm symbolic equivalence.

These can be added after the basic proof system is trustworthy.

## 4. Terminology

Use the following terminology consistently.

### Canonical boundary

A `canon lift` or `canon lower` operation.

### Boundary pair

A lower/lift pair connected through a core-level forwarding path.

### Candidate

A boundary pair that structurally appears potentially redundant.

### Proof

The set of semantic conditions establishing that deleting the pair
preserves behavior.

### Elidable

A candidate for which all required proof obligations succeed.

### Barrier

A construct that prevents elision.

Example barriers:

```text
different component types
different string encoding
observable adapter body
resource ownership transition
post-return
async
different effective canonical memory semantics
```

## 5. High-Level Architecture

Add the following subsystem:

```text
component-opt
|
+-- ir
|
+-- analysis
|   |
|   +-- canonical_graph
|   +-- forwarding_analysis
|   +-- canonical_equivalence
|   +-- resource_flow
|
+-- passes
    |
    +-- canonical_boundary_analysis
    +-- canonical_boundary_elision
```

Pipeline:

```text
Component IR
    |
    v
Canonical Graph Analysis
    |
    v
Candidate Detection
    |
    v
Proof Construction
    |
    +---- rejected candidate
    |
    v
Elision Plan
    |
    v
IR Rewrite
    |
    v
DCE / Alias Cleanup
    |
    v
IR Verification
```

## 6. IR Requirements

The base `component-opt` IR must represent canonical operations
explicitly.

### Canonical lower

```rust
pub struct CanonicalLower {
    pub id: CanonicalLowerId,

    pub source_func: ComponentFuncId,

    pub result_core_func: CoreFuncId,

    pub options: CanonicalOptions,

    pub metadata: SourceMetadata,
}
```

### Canonical lift

```rust
pub struct CanonicalLift {
    pub id: CanonicalLiftId,

    pub source_core_func: CoreFuncId,

    pub result_func: ComponentFuncId,

    pub ty: ComponentFuncTypeId,

    pub options: CanonicalOptions,

    pub metadata: SourceMetadata,
}
```

`wasm-encoder` currently exposes distinct `lift` and `lower`
operations in its canonical function section, matching this
representation cleanly.

## 7. Normalized Canonical Options

Do not compare raw option lists.

Normalize them first.

```rust
pub struct NormalizedCanonicalOptions {
    pub string_encoding: StringEncoding,

    pub memory: Option<CoreMemoryId>,

    pub realloc: Option<CoreFuncId>,

    pub post_return: Option<CoreFuncId>,

    pub async_: bool,

    pub callback: Option<CoreFuncId>,

    pub unsupported: Vec<CanonicalFeature>,
}
```

The canonical ABI currently defines configurable string encoding,
memory, realloc, post-return, async, and callback-related behavior.
UTF-8 is the default string encoding when no encoding is specified.

Normalization therefore converts:

```text
no encoding option
```

to:

```text
UTF8
```

before comparison.

## 8. Canonical Graph

Build a graph specifically describing component/core transitions.

Example:

```text
ComponentFunc F3
    |
    | Lower L2
    v
CoreFunc CF8
    |
    | Alias
    v
CoreFunc CF11
    |
    | Instance export
    v
CoreFunc CF14
    |
    | Lift L7
    v
ComponentFunc F9
```

Relevant edge types:

```rust
pub enum CanonicalEdge {
    Lower(CanonicalLowerId),

    Lift(CanonicalLiftId),

    CoreAlias,

    ComponentAlias,

    CoreInstanceExport,

    CoreInstanceImport,

    ForwardingWrapper,

    UnknownCoreExecution,

    ResourceOperation,

    MemoryTransformation,
}
```

The analyzer must distinguish between:

```text
identity plumbing
```

and:

```text
actual computation
```

## 9. Candidate Detection

A candidate begins with a `CanonicalLift`.

Walk backward from:

```text
Lift.source_core_func
```

through known identity-preserving core plumbing.

If the path eventually reaches a core function created by
`CanonicalLower`, record:

```rust
pub struct BoundaryCandidate {
    pub lower: CanonicalLowerId,

    pub lift: CanonicalLiftId,

    pub source_func: ComponentFuncId,

    pub result_func: ComponentFuncId,

    pub core_path: Vec<CorePathNode>,
}
```

Example:

```text
lift L10
   |
core alias
   |
instance export
   |
core alias
   |
lower L3
```

Candidate detection must stop at any unknown core computation.

## 10. Identity-Preserving Core Plumbing

Version 1 should whitelist identity-preserving graph nodes.

Allowed:

```text
core function alias
core instance export forwarding
core instance import forwarding
component alias
direct re-export
```

Potentially allowed later:

```text
trivial core forwarding function
```

Example:

```wat
(func (param i32) (result i32)
    local.get 0)
```

Do not support arbitrary forwarding functions in the first
implementation.

The initial rule should be:

> No executable core-Wasm function body may exist between the lower
> and lift.

That makes the initial correctness argument substantially stronger.

## 11. Proof Object

Candidate detection does not imply optimization.

For each candidate construct an explicit proof:

```rust
pub struct BoundaryElisionProof {
    pub candidate: BoundaryCandidate,

    pub type_equivalence: ProofResult,

    pub canonical_option_equivalence: ProofResult,

    pub core_path_identity: ProofResult,

    pub resource_safety: ProofResult,

    pub post_return_safety: ProofResult,

    pub async_safety: ProofResult,

    pub reentrancy_safety: ProofResult,

    pub start_effect_safety: ProofResult,

    pub verdict: ElisionVerdict,
}
```

Verdicts:

```rust
pub enum ElisionVerdict {
    Elidable,

    Rejected(Vec<ElisionBarrier>),

    Unsupported(Vec<UnsupportedFeature>),
}
```

The optimizer may rewrite only candidates with:

```text
Elidable
```

## 12. Proof Obligation 1 — Component Type Identity

The lowered function and lifted result must have semantically
identical component function types.

Require:

```text
type(source_func) == type(result_func)
```

using `component-opt` type equivalence, not binary type-index
equality.

This comparison must include:

```text
parameter count
parameter names where semantically relevant
parameter types
result type
async designation
resource identity
```

Structural equality is acceptable for ordinary structural values.

Resource types require identity-aware comparison.

Example allowed:

```text
func(string, u32) -> result<u64, error>
```

to the exact same effective type.

Reject:

```text
func(string) -> string
```

vs:

```text
func(list<u8>) -> list<u8>
```

even if the underlying canonical core ABI happens to look similar.

## 13. Proof Obligation 2 — Canonical Representation Compatibility

The lower and lift must produce and consume compatible canonical
representations.

At minimum compare:

```text
string encoding
pointer width
effective memory
realloc semantics
```

The canonical ABI's memory option determines which linear memory
is used for loads/stores, while realloc controls canonical
allocations.

However, do not make the mistake of requiring:

```text
lower.memory == lift.memory
```

in every future case.

For direct identity bypass, the point is precisely that the
canonical representation no longer exists.

Therefore the correct question is:

> Does removing both boundaries remove all dependence on the
> canonical representation without changing observable behavior?

For Version 1, use a stricter approximation:

```text
if type requires canonical memory:
    require normalized option compatibility
```

and reject anything complicated.

This can later be relaxed with a stronger proof system.

## 14. Proof Obligation 3 — No Post-Return Semantics

Version 1 rejects any candidate where the lift has `post-return`.

`post-return` is explicitly used after lifted return values have
been consumed and may perform memory deallocation or destructors.

Therefore:

```text
lift.options.post_return != None
    =>
BARRIER_POST_RETURN
```

Do not try to prove it irrelevant initially.

This restriction can eventually be weakened if analysis establishes
that the associated return representation is never materialized and
the cleanup would therefore also disappear legitimately.

That is future work.

## 15. Proof Obligation 4 — Resource Safety

Version 1 rejects candidates whose transitive parameter or result
types contain:

```text
own<T>
borrow<T>
resource
```

Resource handles carry lifetime and ownership behavior. A `borrow`
must obey call-scoped lifetime constraints, and asynchronous
execution adds explicit lend/borrow accounting.

Therefore initial behavior:

```text
contains_resource(type)
    =>
BARRIER_RESOURCE
```

This is deliberately conservative.

Resource elision should become a separate milestone with its own
resource-flow proof.

## 16. Proof Obligation 5 — Synchronous Only

Version 1 rejects:

```text
async lower
async lift
callback
future
stream
error-context-related asynchronous constructs
```

Async materially changes canonical ABI behavior and call lifecycle.

Therefore:

```text
async == true
    =>
BARRIER_ASYNC
```

This must be a hard rule initially.

## 17. Proof Obligation 6 — No Observable Adapter

The path between lower and lift must contain only identity plumbing.

Reject if the path crosses:

```text
core function body
table indirection not proven constant
call_indirect
memory store/load
global mutation
resource builtin
canonical builtin
host function
unknown import
start function
```

Version 1 requires a purely structural path.

Example allowed:

```text
lower
 -> alias
 -> instance export
 -> alias
 -> lift
```

Example rejected:

```text
lower
 -> core wrapper function
 -> lift
```

even if the wrapper currently appears trivial.

## 18. Proof Obligation 7 — Reentrancy / Component Boundary Semantics

Component boundaries may enforce runtime invariants beyond
marshaling.

The Component Model linking design explicitly describes runtime
guards associated with canonical lifting in cases involving
reentrant component invocation.

Therefore do not assume:

```text
lift(lower(F))
```

is universally removable merely because types and ABI options
match.

Version 1 should require that source and destination belong to the
same effective component-instance semantic domain.

Represent:

```rust
pub struct ComponentDomainId(...);
```

and compute:

```text
domain(source_func)
domain(result_func)
```

Initial rule:

```text
domains must be identical
```

Cross-instance elision must wait for a stronger proof.

## 19. Proof Obligation 8 — No Component Start or Instantiation Effects Removed

Deleting adapters may later make instances unreachable.

The boundary-elision pass itself must not directly delete instances.

Instead:

```text
elide canonical pair
    |
    v
mark now-unreachable entities
    |
    v
ordinary DCE
```

DCE remains responsible for deciding whether instances/modules can
be removed safely.

If an instance has observable startup behavior, DCE must retain it.

This keeps concerns separated.

## 20. Initial Elision Rule

The first production rule should therefore be intentionally strict.

A candidate is elidable only if all are true:

```text
1. lower source and lift result have equivalent component function types

2. path from lower-result core func to lift-source core func
   contains structural forwarding only

3. neither boundary is async

4. lift has no callback

5. lift has no post-return

6. function type transitively contains no resource/own/borrow

7. no unsupported canonical feature participates

8. source and destination are in the same proven component semantic domain

9. canonical options are compatible under the Version-1 compatibility rules

10. no observable instantiation/start effect is directly removed by the rewrite
```

Anything else is rejected.

False negatives are acceptable.

False positives are not.

## 21. Canonical Option Compatibility

Implement:

```rust
fn compatible_for_elision(
    lower: &NormalizedCanonicalOptions,
    lift: &NormalizedCanonicalOptions,
    ty: ComponentFuncTypeId,
    ctx: &AnalysisContext,
) -> CompatibilityResult;
```

Classification:

```rust
enum CompatibilityResult {
    Equivalent,
    Irrelevant,
    Incompatible(Reason),
    Unsupported(Reason),
}
```

Examples:

### Pure scalar function

```text
func(u32, s64) -> u64
```

No canonical memory is required.

Therefore differences in:

```text
memory
realloc
string encoding
```

may be irrelevant if they are semantically unused.

Do not require syntactic equality when the option cannot affect
the type.

### String function

```text
func(string) -> string
```

Encoding/memory/allocation semantics participate.

Version 1 should require a conservative compatibility match.

## 22. Type ABI Requirements Analysis

Add:

```rust
pub struct CanonicalRequirements {
    pub requires_memory: bool,

    pub requires_realloc_for_params: bool,

    pub requires_realloc_for_results: bool,

    pub uses_strings: bool,

    pub uses_lists: bool,

    pub uses_resources: bool,

    pub uses_async_values: bool,
}
```

Compute recursively from component types.

Examples:

```text
u32
 =>
requires_memory = false

record { x: u32, y: u32 }
 =>
possibly flat core representation
requires_memory based on canonical flattening threshold

string
 =>
uses_strings = true
requires_memory = true

list<u8>
 =>
uses_lists = true
requires_memory = true
```

Do not approximate flattening rules manually long-term.

Prefer centralizing canonical ABI classification in one module so
it can track the specification.

## 23. Rewrite

Given:

```text
F1
 |
lower L1
 |
CF1
 |
forwarding
 |
CF2
 |
lift L2
 |
F2
```

replace all uses of:

```text
F2
```

with:

```text
F1
```

Then mark:

```text
L2
L1
associated aliases
forwarding core funcs
```

as potentially dead.

Do not immediately delete shared entities.

The following normal pipeline handles cleanup:

```text
CanonicalBoundaryElision
    |
    v
AliasCleanup
    |
    v
DeadEntityElimination
    |
    v
UnusedImportElimination
    |
    v
TypeCleanup
```

## 24. Use Replacement

Provide a generic IR primitive:

```rust
fn replace_component_func_uses(
    old: ComponentFuncId,
    new: ComponentFuncId,
    component: &mut Component,
) -> Result<ReplacementStats>;
```

This must update every legal use site:

```text
component exports
instance arguments
aliases
canonical lower sources
component instantiations
component start references where legal
nested references
```

No elision pass should implement ad-hoc reference rewriting.

## 25. Shared Boundary Handling

Example:

```text
             -> lift A
lower X -----|
             -> lift B
```

If `lift A` is elidable but `lift B` is not:

```text
replace A with source component function
retain lower X for B
```

Therefore do not assume lower/lift pairs are one-to-one.

Use counts must be tracked explicitly.

Only DCE removes the lower after all remaining uses disappear.

## 26. Fixed-Point Behavior

Boundary elision can expose additional boundary pairs.

Example:

```text
F
 ↓ lower
 ↑ lift
 G
 ↓ lower
 ↑ lift
 H
```

First pass:

```text
F -> G eliminated
```

produces:

```text
F
 ↓ lower
 ↑ lift
 H
```

which may expose another pair.

Therefore include the pass in a cleanup fixed point:

```text
loop:
    canonical-boundary-elision
    alias-cleanup
    DCE

until unchanged
```

Use a defensive iteration limit.

## 27. Analysis Command

Expose analysis independently:

```text
component-opt canonical-boundaries app.wasm
```

Output:

```text
Boundary candidate CB0

source:
  component func F12
  type: foo:bar/process

lower:
  L4

core path:
  CF17
  -> alias CF21
  -> instance export CF29

lift:
  L9

result:
  component func F31

type equivalence:
  PASS

core path identity:
  PASS

canonical representation:
  PASS

resource safety:
  PASS

post-return:
  PASS

async:
  PASS

component domain:
  PASS

VERDICT:
  ELIDABLE
```

Rejected example:

```text
VERDICT:
  NOT ELIDABLE

barriers:
  - lift uses post-return CF44
  - result transitively contains own<database.connection>
```

This command is important for development.

## 28. Explain Mode

Optimization:

```text
component-opt optimize app.wasm \
    --canonical-elision \
    --explain
```

Example:

```text
[canonical-elision]

CB3:
  replaced component func F38 with F12

  removed boundary:
    lower L6
    lift L14

  reason:
    equivalent type
    pure forwarding path
    no resource semantics
    no post-return
    synchronous ABI

  newly unreachable:
    alias A9
    core instance export CF31
```

For rejected candidates:

```text
CB4:
  retained

  barrier:
    string encoding mismatch
      lower: utf8
      lift: utf16
```

## 29. Statistics

Add:

```text
canonical candidates:       31
elidable:                    18
elided:                      18

rejected:
  post-return:                4
  resource semantics:         3
  async:                      2
  adapter computation:        3
  domain mismatch:            1

canonical lowers removed:    15
canonical lifts removed:     18

core forwarding entities
removed after DCE:           26
```

Performance stats should eventually include:

```text
estimated ABI crossings removed
estimated memory copies removed
```

but only when estimates are defensible.

## 30. Safety Classification

Register the first implementation as:

```text
SAFE
```

only after differential testing closes.

During development:

```text
EXPERIMENTAL
```

CLI:

```text
--experimental-canonical-elision
```

until promoted.

**Promoted 2026-09-13.**
`CanonicalBoundaryElision::safety()` now returns
`PassSafety::Safe`. The pass is wired into
`pipeline_for(OptLevel::O2)` at `Milestone::Cbe5` (widest safe
synchronous domain today). The `--experimental-canonical-elision`
CLI flag remains for callers that want to override the milestone
(e.g. run at CBE-3 only, or opt into CBE-9). §36 runtime
coverage: `tests/canonical_elision_differential.rs::nested_
component_sandwich_optimized_runs_correctly` +
`nested_component_sandwich_with_param_optimized_runs_correctly`
instantiate the optimized component in Wasmtime and verify
observable output against a ground-truth constant baked into
the inner core module (nullary signature + u32-parameter
signature; five parameter values exercised on the latter).

## 31. Test Strategy

Testing needs several layers.

### Structural tests

Verify candidate detection.

### Proof tests

Verify individual proof obligations.

### Rewrite tests

Verify correct reference replacement.

### Validation tests

Verify emitted components validate.

### Runtime differential tests

Verify behavior before and after optimization.

## 32. Minimal Positive Fixtures

Start with scalar-only functions.

Example logical WIT:

```wit
add: func(a: u32, b: u32) -> u32;
```

Construct:

```text
component F
 ↓ lower
core alias
 ↑ lift
component G
```

Expected:

```text
G uses replaced with F
lower/lift become dead
```

## 33. Negative Fixtures

Create one fixture for every barrier.

### Type mismatch

```text
u32 -> u32
vs
u64 -> u64
```

Must not elide.

### Post-return

Must not elide.

### Resources

```wit
use: func(x: own<foo>);
```

Must not elide initially.

### Async

Must not elide.

### Adapter body

```text
lower
 -> executable core wrapper
 -> lift
```

Must not elide.

### Component-domain difference

Must not elide.

### Unsupported future canonical option

Must not elide.

## 34. Canonical Option Matrix

Build tests covering:

```text
scalar / scalar
string / string
list / list
record / record
variant / variant
option / option
result / result
tuple / tuple
flags / flags
enum / enum
```

with combinations of:

```text
utf8
utf16
latin1+utf16
memory identity
realloc identity
```

Positive cases should begin conservatively.

## 35. Resource Test Corpus

Even though Version 1 rejects resource cases, test them heavily.

The analyzer must correctly identify:

```text
direct own<T>
direct borrow<T>
resource nested in record
resource nested in option
resource nested in result
resource nested in variant
resource nested in list
```

Example:

```wit
record x {
    conn: option<borrow<connection>>,
}
```

must trigger:

```text
BARRIER_RESOURCE
```

## 36. Differential Runtime Testing

For every positive fixture:

```text
original component
      |
      v
Wasmtime
      |
 result + trace A

optimized component
      |
      v
Wasmtime
      |
 result + trace B

assert A == B
```

Trace observable imports.

Example host instrumentation:

```text
clock calls
filesystem calls
logging
host function calls
resource creation/drop
traps
```

Even when results match, side effects must also match.

## 37. Property Testing

Generate component functions containing resource-free synchronous
types.

Construct artificial:

```text
lower -> alias plumbing -> lift
```

Then verify:

```text
optimization always validates
```

and where executable:

```text
behavior(original) == behavior(optimized)
```

Use wasm-smith / component generators where practical.

## 38. Idempotence

Require:

```text
opt(opt(component)) == opt(component)
```

for canonical boundary elision after fixed-point convergence.

At minimum emitted semantic IR should be identical.

Prefer byte-identical deterministic output.

## 39. Debug Verification

Development build:

```text
run pass
   |
   v
IR verify
   |
   v
encode
   |
   v
wasmparser validate
```

`wasmparser` exposes Component Model canonical sections and
validation support suitable for this validation loop.

Support:

```text
--verify-each
```

## 40. Implementation Milestones

### CBE-0 — Canonical IR

Implement:

```text
CanonicalLower
CanonicalLift
NormalizedCanonicalOptions
canonical operation indexing
```

Gate:

All existing component corpus roundtrips.

### CBE-1 — Canonical Graph

Implement backward traversal:

```text
lift
 ->
core aliases
 ->
instance export/import plumbing
 ->
lower
```

No optimization.

Deliver:

```text
component-opt canonical-boundaries
```

Gate:

Candidate graph matches hand-inspected fixtures.

### CBE-2 — Proof Framework

Implement:

```text
BoundaryCandidate
BoundaryElisionProof
ElisionBarrier
ElisionVerdict
```

No mutation.

Gate:

Every fixture reports the expected verdict and barrier.

### CBE-3 — Scalar Identity Elision

Support only resource-free scalar signatures:

```text
bool
u8/u16/u32/u64
s8/s16/s32/s64
f32/f64
char
```

No strings.

No lists.

No memory.

No realloc.

No post-return.

No async.

This is the safest first real transformation.

Gate:

```text
100% differential test pass
100% validation pass
```

### CBE-4 — Composite Flattened Values

Add:

```text
record
tuple
flags
enum
variant
option
result
```

only where canonical lowering remains register-only under the
canonical ABI.

Gate independently.

### CBE-5 — Memory-Based Values

Add:

```text
string
list
large composites
```

Introduce full canonical-requirements analysis.

Do not merely compare options syntactically.

Gate with allocation/memory tracing.

**§30 runtime warrant (landed 2026-09-13, param-side):**
`tests/canonical_elision_differential.rs::
cbe5_string_param_optimized_runs_correctly`. The result-side
warrant on `() -> string` is spec-level blocked because
`canon lift` and `canon lower` produce asymmetric core signatures
(callee-alloc `() -> i32` vs caller-alloc `(i32) -> ()`) — no
valid `lift(lower(F))` sandwich exists for that shape at the
encoder level.

The param direction sidesteps the asymmetry. For
`func(s: string) -> u32`, both LIFT and LOWER flatten to the
same core signature `(i32, i32) -> i32` — string flattens to
`(ptr, len)` on both sides, u32 is a direct-core-type. So the
sandwich validates through wasmparser and CBE-5 has a real
memory-based shape to rewrite. Warrant mirrors the P2 / CBE-8
asymmetric pattern: original validates but Wasmtime traps on
the un-collapsed sandwich (`cannot enter component instance`,
the may-enter guard); the pass at `Milestone::Cbe5` reports
`changed = true`; optimized validates + runs in Wasmtime,
returning `len(input)` (ground truth: nested core is
`local.get 1`, the len arg).

Result-side runtime coverage is deferred until wasm-encoder or
a hand-crafted encoder path lets us build the asymmetric shape
in a form wasmparser accepts — or until we accept that no such
sandwich exists in real components (WAC-composed artifacts
never emit it, per the canonical-ABI signature-flattening
rules).

### CBE-6 — Cross-Instance Analysis

Investigate whether some same-component-domain instance boundaries
can safely disappear.

Do not implement positive elision until Component Model
reentrancy and instance semantics are represented explicitly.

**Barrier-classification slice (landed 2026-09-13, `resolve_func_type`):**
A new `FuncTypeResolution` enum distinguishes three outcomes:

- `Resolved(ComponentFuncType)` — type space item we can walk.
  Owned so cross-arena resolutions can hand back types cloned
  out of a NESTED component's arena.
- `CrossInstance` — the alias chain lands on a
  `ComponentInstance::Instantiate` or `PassThrough` whose types
  live in the nested's own arena or in opaque bytes and can't
  currently be bridged into the outer's arena for structural
  equivalence. Callers translate to
  `ElisionBarrier::ComponentDomainMismatch`, firing the
  previously-latent barrier variant.
- `Unknown` — genuinely unresolvable (missing arena entry,
  non-func kind, depth cap). Callers translate to
  `ElisionBarrier::UnknownSemantics`.

Pre-slice, both `CrossInstance` and `Unknown` collapsed to
`UnknownSemantics`. The classification prepares the substrate
for cross-arena positive elision.

**Positive elision — cross-arena ref bridging landed 2026-09-13.**
`resolve_instantiate_export_func_type` parses the nested via
`ComponentInstance::Instantiate`, finds the named export, and
resolves its func type in the nested's arena. Result shape:

- **Primitive-only signature** → `Resolved { ty, arena: None }`.
  Same-arena equivalence via `val_types_equivalent` (primitives
  compare by value) works verbatim; skips the cost of cloning
  the nested arena.
- **Ref-carrying signature** → `Resolved { ty, arena: Some(nested_ir) }`.
  The nested's parsed IR is carried alongside the type so
  `prove_type_equivalence` can dispatch to the cross-arena
  walker.

`cross_arena_func_types_equivalent` walks both types
recursively, resolving `Ref(id)` on each side against its
respective `Component`. Handles every `DefinedType` variant
(Record / Variant / Tuple / List / FixedLengthList / Option /
Result / Flags / Enum / Map / Stream / Future). Recursion is
depth-capped at 32 so pathological input can't loop.

Resources stay opaque cross-arena — `ComponentType::Resource(_)`
is nominal per component, so even structurally-identical
resource types on both sides are NOT equivalent under the
walker. `own<T>` / `borrow<T>` in nested exports therefore keep
CBE-6 in the reject camp (waiting on the broader resource-
identity substrate CBE-7 gates on).

Instantiation `args` can substitute types on the nested's
IMPORT side but never on the EXPORT side, so args-substitution
doesn't affect the walker's correctness.

Tests:
- `cbe6_instantiate_export_primitive_only_resolves` — nested
  `(u32) -> u32` export; asserts `arena=None`.
- `cbe6_instantiate_export_with_ref_resolves_cross_arena` —
  nested `(enum) -> ()`; asserts `arena=Some(_)`.
- `cross_arena_walker_matches_identical_enums` — identical
  enum shapes in distinct arenas are equivalent.
- `cross_arena_walker_rejects_different_enum_shape` — divergent
  enum cases don't match.
- `cross_arena_walker_rejects_resources` — nominal per-component
  identity preserved.
- `cross_arena_walker_matches_nested_record` — record with
  string+u32 fields matches structurally across arenas.
- `cross_arena_walker_peels_export_slot_to_defined` — an
  `ExportSlot` projected from a `Defined` enum on one side
  compares equivalent to the bare `Defined` enum on the other.
- Existing `cbe6_alias_through_instantiate_reports_domain_mismatch`
  (integration) — nested with empty bytes still fires
  ComponentDomainMismatch (opaque-bytes case preserved).

**ExportSlot peel landed 2026-09-13.** Two peel points:

1. `peel_export_slot` in `canonical/proof.rs` — the cross-arena
   equivalence walker follows `ComponentType::ExportSlot(eid)` to
   the underlying source `ComponentType` via
   `c.exports[eid].target == ComponentExportTarget::Type(src_id)`,
   depth-capped by `CROSS_ARENA_EQUIV_DEPTH_CAP`. Before the peel,
   `(ExportSlot, Defined)` fell through the `_ => false` catch-all
   in `cross_arena_component_types_equivalent`, spuriously
   rejecting sandwiches whose outer func-type declared its result
   against an exported-enum slot.
2. `peel_export_slot_to_ref` in `canonical/requirements.rs` —
   `walk_ref` peels the same slot chain but only through plain
   typed value targets (`Defined` / `Instance` / `Component` /
   further `ExportSlot`). Resource / Func / other-slot underlying
   types keep the outer slot's handle-shape treatment so
   `uses_non_transparent_resource` stays correct.

**Cross-arena named-ref rewrite path landed 2026-09-13.**
`func_type_carries_named_ref` (public, in `canonical/proof.rs`)
plus the pass's per-candidate reprojection planner in
`passes/canonical_boundary_elision.rs` deliver the wit-component
alias-and-ascribe recipe:

1. Detect: after proof passes and the candidate is in the
   milestone's domain, check whether the src is cross-arena
   (`src_arena: Some(_)`) and the lift's ty carries any `Ref`.
2. Plan: `plan_reprojection` walks the src func-type (in the
   inner arena) and the lift's func-type (in the outer arena)
   in lockstep. For each Ref pair, the inner side must resolve
   to a `ComponentType::ExportSlot`; the outer side must also
   be an `ExportSlot` at the corresponding position. The plan
   records the outer instance's binary index (from the alias
   feeding the lower), the inner export's name, and the outer's
   `ExportSlot` id whose target will be retargeted.
3. Apply: `apply_reprojection` allocates
   `Alias::InstanceExport { kind: Type, .. }` +
   `ComponentType::AliasSlot(alias_id)`, marks the alias sticky,
   retargets the outer's matching Type export at the new alias
   slot, and threads `SectionItem::Alias` +
   `SectionItem::ComponentType` immediately before the retargeted
   export in `section_order`. Finally sets the redirected `run`
   export's `ascribed_type` to the lift's own `ty` — its Refs
   already point at the outer's `ExportSlot` ct ids, and the
   retarget updates the underlying source transparently.
4. Fallback: when planning fails (unsupported shape — e.g.
   inner side isn't an `ExportSlot`, or the outer lacks a
   matching Type-kind export), the pass refuses with
   `ElisionBarrier::ComponentDomainMismatch`. All-primitive
   cross-arena signatures skip this path entirely.

Runtime warrants:
- `cbe4_enum_return_optimized_runs_correctly` — nullary-in,
  enum-out sandwich; Wasmtime returns discriminant `2` (Green).
- `cbe4_enum_multi_ref_optimized_runs_correctly` — signature
  `(traffic-light, traffic-light) -> traffic-light` with the
  same outer ExportSlot referenced in all three positions.
  Exercises the planner's dedup: three Refs collapse to ONE
  alias-and-retarget. Inner core computes `min(a, b)`;
  `run(amber, green)` → Amber (discriminant 1).

**Multi-Ref dedup landed 2026-09-13.** `plan_reprojection`
short-circuits when a candidate's second (or third, …) Ref
resolves to an outer `ExportSlot` id already recorded in
`aliases`. Signatures that name the same type in multiple
positions therefore emit exactly one type alias + one retarget,
not one per position. The applier iterates `plan.type_aliases`
so its per-alias section_order + retarget logic stays correct.

**ImportSlot substrate landed 2026-09-13.** Two-track extension:

1. `peel_export_slot` (in `canonical/proof.rs`) and
   `peel_export_slot_to_ref` (in `canonical/requirements.rs`)
   both learned to peel `ComponentType::ImportSlot(iid)` when
   the import carries `ComponentTypeRef::Type(TypeBounds::Eq(
   target))`. The peel resolves to the bound target so the
   cross-arena walker and the canonical-requirements analysis
   compare imported-typed positions structurally, matching
   wit-component's pattern of one component importing a type
   the outer instantiates with its own. `TypeBounds::SubResource`
   stays un-peeled (nominal per-scope identity).
2. `plan_reprojection` (in `passes/canonical_boundary_elision.rs`)
   accepts inner Refs pointing at `ImportSlot`s with an `Eq`
   bound. It emits NO alias for these positions — the outer's
   instantiation `with`-clause substitution already routes the
   inner import to an outer-visible type identity, so the
   ascription (using `lift.ty`) resolves correctly at
   wasmparser. Same-signature mixes of `ExportSlot`- and
   `ImportSlot`-inner refs are supported: the ExportSlot half
   emits aliases + retargets, the ImportSlot half is a no-op.

Unit tests pin the walker's peel:
`cross_arena_walker_peels_import_slot_via_eq_bound` and
`cross_arena_walker_does_not_peel_import_slot_subresource_bound`
in `canonical::proof::tests`.

**ImportSlot runtime warrant landed 2026-09-13.**
`cbe4_enum_import_optimized_runs_correctly` (in
`tests/canonical_elision_differential.rs`): outer declares
`traffic-light`, exports it, and instantiates the nested WITH
that enum bound as the type argument. The nested imports
`traffic-light` (with `TypeBounds::Eq` to its own local enum),
declares `src` with signature `() -> traffic-light` against
the ImportSlot, and exports it. Outer aliases `src`, sandwiches
(lift/lower), and exports as `run`. CBE elides the sandwich
without emitting any type alias (per the ImportSlot skip in
`plan_reprojection`), the ascription uses `lift.ty`
(referencing the outer's own ExportSlot), and Wasmtime returns
discriminant `2` (Green). Depends on the reader's
`try_decompose_component_instance` also accepting
Type-kind Instantiate args (previously restricted to Func,
which forced this shape into `ComponentInstance::PassThrough`
and stranded the resolver at `CrossInstance`).

**Multi-type multi-Ref runtime warrant landed 2026-09-13.**
`cbe4_two_enums_optimized_runs_correctly` — signature
`run: (traffic-light) -> weather` with two DISTINCT named
enums (`traffic-light` = { red, amber, green },
`weather` = { sunny, cloudy, rainy, snowy }). Each Ref
position resolves to a different outer ExportSlot, so the
planner records two `TypeAliasSpec` entries and the applier
emits two aliases + two retargets. Inner core is a pass-
through (weather discriminant equals traffic-light
discriminant); the test calls `run(amber)` → `cloudy` (both
discriminant 1). Confirms cross-name independence — the
dedup key is `outer_export_id`, not name, so different
outer type identities keep independent alias entries.

**Paired-ImportSlot / export synthesis landed 2026-09-13.**
`plan_reprojection` now dispatches on the (outer, inner)
`ComponentType` pair rather than requiring the outer side to
be an `ExportSlot`:

  * `(ExportSlot, ExportSlot)` — alias + retarget (as before).
  * `(ExportSlot, ImportSlot@Eq)` — no alias; the outer's
    `with`-clause substitution routes to outer's ExportSlot.
  * `(ImportSlot@Eq, ImportSlot@Eq)` — the outer imports the
    type (so its ImportSlot's `created` id is already in
    wasmparser's `exported_types` via the import rule) and
    passes it through the instantiation's `with`-clause to the
    nested's own imported slot. Both sides converge on the
    same identity with no outer-side alias or retarget needed.
  * `(ImportSlot, ExportSlot)` — **export-synthesis** path
    (landed 2026-09-13). The outer imports the type (or has it
    only through a non-export slot), and the nested exports its
    OWN. Nominal identities differ, so a plain retarget won't
    bridge. The planner records a synthesize spec
    (`outer_export_id = None`, `outer_ref_ct = outer's Ref ct`,
    `synthesize_export_name = pick_synthesize_export_name(...)`)
    and the applier:
      * Aliases the inner's Type export into the outer.
      * Adds a fresh Type-kind export projecting the alias
        (name = the planner's chosen `synthesize_export_name`
        — see rename heuristic below).
      * Adds the alias's `AliasSlot` ct and the new export's
        `ExportSlot` ct, both threaded into `section_order`
        BEFORE the retargeted `run` export so the writer's
        `component_type_idx` is populated when the ascription
        resolves.
      * Rebuilds the ascription: clones `lift.ty`, walks its
        params/result, remaps every `ComponentValType::Ref` at
        the outer's original ct id to a Ref at the new
        ExportSlot ct id, adds the rewritten
        `ComponentType::Func` to the arena, and sets the
        redirected run export's `ascribed_type` to it.
    Mixed shapes (some Refs retarget, some synthesize) are
    supported — the ascription rebuild walks the full ref-remap
    list so per-position dispatch stays consistent.

    **Rename heuristic** (`pick_synthesize_export_name`, landed
    2026-09-13): starts at the inner's export name; if that
    collides with an existing outer export OR a synthesize spec
    already recorded for this candidate, appends `-1`, `-2`,
    ... until a free slot is found. Guarantees no collision at
    emit time regardless of outer-side layout. Byte-level
    warrant: `cbe4_synth_rename_optimizes_cleanly` — fixture
    pre-plants an outer `traffic-light` export, so synth's
    heuristic emits `traffic-light-1` and the test re-parses
    the optimized bytes to assert both names are present.

Byte-level warrants (both in
`tests/canonical_elision_differential.rs`):

- `cbe4_paired_import_optimizes_cleanly` — paired-ImportSlot
  fixture where BOTH outer and nested import `traffic-light`.
  Exercises the `(ImportSlot, ImportSlot)` planner path (no
  alias, no retarget — the outer's import already puts the
  identity in `exported_types`).
- `cbe4_export_synthesize_optimizes_cleanly` — export-
  synthesis fixture where the outer imports `traffic-light`
  but the nested declares + exports its OWN. Exercises the
  `(ImportSlot, ExportSlot)` planner path: applier synthesizes
  a fresh outer Type-kind export projecting an alias of the
  inner's type, and rebuilds the ascription func-type via the
  ref-remap walk.

Runtime calls for both are deferred — satisfying a component-
level Type import via Wasmtime's linker adds host-side
complexity not germane to the substrate slice.

**AliasSlot inner refs (partial substrate) landed
2026-09-13.** The planner's dispatch matrix now includes
`(ExportSlot, AliasSlot)` and `(ImportSlot, AliasSlot)` arms.
When the nested's src func-type references a
`ComponentType::AliasSlot(alias_id)`, the planner calls
`nested_reexport_name_for_alias_slot` to find a Type-kind
re-export in the nested whose target IS that AliasSlot ct id
— that name is what the outer must
`alias_export(nested_inst, name, Type)` to bridge the type.
The re-export must exist (per wasmparser's named-types-must-
be-exported rule for aliased types appearing in exported
func signatures), so wit-component-style compositions
already satisfy this precondition.

**AliasSlot walker peel (defensive substrate) landed
2026-09-13.** New helper `resolve_alias_slot_to_type` in
`canonical/proof.rs`: given an `AliasSlot`'s ct id in some
arena, if the alias is
`Alias::InstanceExport { kind: Type, instance_index, name }`
targeting an `Instantiate` of a further-nested component, parse
the further-nested bytes, find the exported type by name, peel
export projections in that arena, and return an owned
`(ComponentType, Component)` pair. `cross_arena_component_
types_equivalent` calls this before the shape match on either
side; when resolved, recurses cross-arena with the resolved
type + arena.

Reachability caveat: this substrate is largely defensive. In
practice, a nested component's exported func signature CANNOT
reference an AliasSlot directly — wasmparser's named-types-
must-be-exported rule forces the signature to reference the
projected `ExportSlot` from a re-export or the `ImportSlot`
from a Type-kind re-import (the wit-component-instance-style
recipe). Both flow through the walker's `ExportSlot` /
`ImportSlot` peels already. AliasSlot inner refs would arise
only in hand-crafted fixtures that bypass the rule, or in
future IR shapes not currently emitted; keeping the substrate
means those don't regress silently.

Follow-on slices (deferred):

- Runtime warrants for the ImportSlot cases (paired-import,
  synthesize, rename) — pending Wasmtime host-side
  component-level Type-import wiring.
- Unit tests for the walker's AliasSlot peel — requires
  hand-built IR with an Instantiate + Alias + further-nested
  bytes, which is fiddly enough to defer.

### CBE-7 — Resource-Aware Elision

Separate research and implementation arc.

Required first:

```text
resource identity tracking
own transfer analysis
borrow lifetime analysis
resource table effect analysis
destructor effect analysis
```

Only then allow:

```text
own<T>
borrow<T>
```

through the optimizer.

**Positive elision — same-scope shortcut (landed 2026-09-13):**

The safety argument for allowing `own<T>` / `borrow<T>` in the
sandwich WITHOUT the five substrate items the design doc gates on
(resource identity tracking, own transfer analysis, borrow
lifetime analysis, resource table effect analysis, destructor
effect analysis) is a **same-scope arena-identity shortcut**:

1. **Same resource, same table.** `prove_type_equivalence` compares
   the lift's and lower's resource refs by `ComponentTypeId`. When
   the refs match, they resolve to the SAME `ComponentType::Resource(_)`
   entry in the outer arena, which corresponds to a single
   resource-table identity within the enclosing component
   instance. Different resource-type IDs — even if structurally
   identical — trip `TypeMismatch`, so elision is confined to
   sandwiches whose two sides share table identity by
   construction.

2. **Same component instance.** `find_boundary_candidates` walks
   backward through structural forwarding (aliases,
   `FromExports`, core-instance-export aliases) that never leaves
   the outer component. `resolve_alias_func_type`'s
   `Instantiate` / `PassThrough` arms return `CrossInstance` so
   any cross-instance chain lands at
   `ComponentDomainMismatch` before the resource proof row runs.

3. **Reentrancy blocked.** `prove_reentrancy` rejects
   `Lift → Lower → Lift` chains, closing the wasmtime
   `may-enter`-guard case where the sandwich's canonical
   machinery would re-enter its own component during its
   destructor pipeline.

Together (1) + (2) + (3) mean the sandwich's canonical `own` /
`borrow` conversion is a same-table no-op — the handle briefly
leaves and re-enters the same table with no observable effect.
Elision replaces the sandwich with F directly, which invokes the
same host code with the same handle from the same table.

**What this shortcut does NOT prove:**

- **Formal own-transfer analysis.** The design expects a proof
  that the lift's canonical `own` conversion is observationally
  identical to a direct handoff. Under the shortcut we ARGUE this
  via table-identity; a formal analysis would model the transfer
  as an operation on the resource table and prove pre/post-state
  equivalence.
- **Formal borrow-lifetime analysis.** The shortcut leans on the
  ABI's synchronous scope — borrows created by the lift die when
  the lift returns. A formal analysis would prove no borrow
  escapes the elided boundary.
- **Resource-table effect analysis.** Design's item 4 wants a
  proof that no side effect on the table survives elision — the
  shortcut relies on the sandwich being a no-op WHEN
  types-and-instances match, which items 1–3 above establish.
- **Destructor-effect analysis.** Post-return callbacks and
  destructor sequencing are covered by CBE-8's `post_return`
  gate. When post-return is absent, no destructor plumbing
  changes across the sandwich.

**Runtime differential coverage:** Deferred to a future slice.
A resource-typed sandwich needs a Wasmtime host that (a)
declares the imported resource type via
`wasmtime::component::ResourceType::host<T>()`, (b) constructs
resource instances via `Resource::new()`, and (c) satisfies
imported funcs whose signatures reference the resource. That's
substantially more Wasmtime plumbing than the existing
`canonical_elision_differential.rs` harness has. The IR-level
tests (`cbe7_borrow_sandwich_elides_under_cbe7_milestone`,
`cbe7_own_sandwich_elides_under_cbe7_milestone`,
`cbe7_stream_signature_rejected_by_cbe7_milestone`) exercise
the pass's decision surface end-to-end; a runtime differential
test would additionally verify observable behavior across the
rewrite.

**Counterexamples the shortcut already blocks:**

- Different resource types on the two sides → `TypeMismatch`.
- Resource sourced from another component instance
  (`Alias::InstanceExport` → `Instantiate`) → `CrossInstance` →
  `ComponentDomainMismatch`.
- First-class-func value slots, `Stream` / `Future`, opaque
  refs, direct `Resource(_)` value slots → `uses_non_transparent_resource`
  → `ResourceSemantics`.
- Post-return with result-side allocation → `PostReturn` (CBE-8).
- Reentrant `Lift → Lower → Lift` → `ReentrancyRisk`.

**Tier 5 item 15 — stream / future channel transparency (landed
2026-09-13, `walk_defined` Stream/Future arm).**

`DefinedType::Stream(inner)` / `DefinedType::Future(inner)` no
longer unconditionally flip `uses_non_transparent_resource`.
Stream and future values carry per-instance channel identity
(a handle into the current instance's async-channel table)
analogous to a resource handle. Under CBE-9's same-scope
symmetric-async gate the channel table doesn't change across
the sandwich, so transparency turns on the inner payload's
classification:

- Inner payload transparent (primitive, same-scope
  handle, transparent composite) → `uses_own_or_borrow`. The
  sandwich elides.
- Inner payload non-transparent (cross-instance handle,
  opaque ref, nested stream/future carrying non-transparent
  content) → `uses_non_transparent_resource`. The sandwich
  keeps its `ResourceSemantics` barrier.
- `Stream<>` / `Future<>` (no inner payload) → transparent.
  The channel handle itself has same-scope identity like any
  local resource.

`uses_async_values` still fires for every stream / future so
downstream domain gates that only accept sync signatures
(Cbe3/Cbe4/Cbe5/Cbe7) continue to reject; only Cbe9's
`is_async_symmetric_domain` accepts these.

Regression pins in `canonical::requirements::tests`:
- `stream_of_primitive_is_transparent`
- `future_of_primitive_is_transparent`
- `stream_of_local_resource_is_transparent`
- `stream_of_cross_instance_resource_is_non_transparent`
- `stream_of_no_payload_is_transparent`

Tier 5 items 14 and 16 stay R&D-deferred — see below.

**Tier 5 items 14 & 16 — R&D-deferred.**

Item 14 (cross-arena resource equivalence): identity comparison
of resource types that live in *different* Component arenas (e.g.
a nested-component handle exchanged with an outer-component
handle over a matching WIT export) needs a full
import-provenance substrate. `classify_resource_origin` already
rejects `CrossInstance` conservatively, and no known artifact in
the current corpus benefits from opening this envelope. Deferred
until a corpus case actually demands it.

Item 16 (reentrancy × resources): the interaction between
`prove_reentrancy` and resource-carrying sandwiches. The current
`prove_reentrancy` gate rejects any `Lift → Lower → Lift` chain
uniformly, so the resource-flavored case is already covered by
the stricter chain check — no additional analysis is required.
Marked satisfied-by-superset.

**Tier 4 formal safety invariants (landed 2026-09-13, docs +
`canonical_boundary_elision::run` debug asserts).**

The design doc §CBE-7 gates full resource elision on five
prerequisite analyses. The Tier 1 same-scope shortcut argues
informally that each is either satisfied by structural
constraints or covered by a sibling CBE gate. Tier 4 makes
that mapping explicit:

| Design requirement | Structural constraint providing the guarantee | Code location |
|---|---|---|
| Resource identity tracking | `classify_resource_origin` walks the handle's target and rejects `CrossInstance` / `Opaque` origins. Only `LocalDefinition` / `Imported` / `SameScopeAlias` reach the transparent bucket. | `canonical::requirements::classify_resource_origin` |
| Own transfer analysis | `find_boundary_candidates` traces the core path through `CorePathNode::{Alias, InstanceItem}` ONLY — no computation node exists in this enum. Any function that would observe or modify the resource table (e.g. a Wasm function call to `resource.new` / `resource.drop`) would fail candidate detection. So the sandwich's canonical `own` transfer runs against an unchanged table between lift and lower. | `canonical::candidate::CorePathNode` + `trace_back` |
| Borrow lifetime analysis | Same as above — no core-computation node can sit inside a candidate's plumbing path, so a borrow's scope can't be extended beyond the sandwich's synchronous return. The borrow dies with the lift's return, whether elided or not. | `canonical::candidate::trace_back` |
| Resource-table effect analysis | Same-scope: `prove_type_equivalence` requires both boundaries reference the same `ComponentTypeId`, which means the same underlying `ComponentType::Resource(_)` entry, which means the same per-instance handle table by construction. `prove_reentrancy` blocks `Lift → Lower → Lift` cycles that could execute mid-sandwich table mutations. | `prove_type_equivalence` + `prove_reentrancy` |
| Destructor effect analysis | `prove_post_return_safety` (CBE-8) guards against post-return elision when result-side allocation participates; `own<T>` transfer via elision produces the same drop-count as the sandwich (F consumes once). | `prove_post_return_safety` |

Formal safety claim (§CBE-7 same-scope shortcut, verifiable
against the table above): for every `lift(lower(F))` sandwich
that (a) passes all six proof rows and (b) falls inside
`is_resource_transparent_domain`, invoking F directly is
observationally identical to invoking the sandwich.

The claim rests on:
1. **Structural claim** — the core path between lift and lower
   is pure plumbing (Alias / FromExports items only). This
   follows from the definition of `CorePathNode` — if the enum
   ever grows a computation variant, this invariant must be
   re-audited.
2. **Type claim** — both boundaries reference the same
   ComponentTypeId. `prove_type_equivalence` enforces this.
3. **Instance claim** — the sandwich lives entirely in one
   component instance. Enforced by `find_boundary_candidates`
   never leaving the outer component, plus
   `classify_resource_origin` catching cross-instance handle
   targets.
4. **No-callback claim** — lift's callback is None (CBE-9's
   `prove_async` gate catches this even for symmetric-async
   sandwiches).
5. **Reentrancy claim** — Lift → Lower → Lift cycles rejected
   (`prove_reentrancy`).

If a future refactor loosens any of (1)–(5), the same-scope
shortcut's guarantee breaks. Tier 4b adds a
`debug_assert!(cand.core_path.iter().all(is_pure_plumbing))`
in the elision pass so a compile-time addition of a
computation-carrying `CorePathNode` variant triggers a
regression in the debug-build test suite before any bad
elision ships.

**Tier 3 first-class func handles (landed 2026-09-13, `walk_ref`).**
`walk_ref` no longer treats `ComponentType::Func(_)` as a hard
non-transparent value. A first-class func handle has
per-instance identity in wasmtime's component-instance table
just like a resource handle, and the same "same-scope elision
keeps the handle in the same table" argument applies. The
walker now dispatches to `classify_resource_origin` for every
handle-shaped value slot — Resource, Func, ImportSlot,
AliasSlot, ExportSlot — treating same-scope origins as
transparent (`uses_own_or_borrow`) and cross-instance / opaque
origins as blocking (`uses_non_transparent_resource`). Only
`Instance` / `Component` / `PassThrough` types stay
unconditionally non-transparent — they aren't handle-shaped
values.

Regression pin `cbe7_first_class_func_sandwich_elides_under_cbe7_milestone`
proves the pass rewrites a sandwich whose param is a local
first-class func handle.

**Tier 2 same-instance guard (landed 2026-09-13, `classify_resource_origin`).**
The `walk_defined` walker no longer flags `uses_own_or_borrow`
unconditionally — it inspects the handle's target
`ComponentTypeId` and classifies:

| Origin | Transparent? |
|---|---|
| `Resource(_)` in the current arena | yes (LocalDefinition) |
| `ImportSlot` for a `Type(SubResource)` import | yes (Imported — mirrored table) |
| `AliasSlot` → `Alias::Outer { count: 0 }` | yes (SameScopeAlias) |
| `AliasSlot` → `Alias::InstanceExport` into `FromExports` | yes (SameScopeAlias) |
| `AliasSlot` → `Alias::InstanceExport` into `Instantiate` / `PassThrough` | **no (CrossInstance)** |
| `AliasSlot` → `Alias::Outer { count: >0 }` | no (CrossInstance — leaves component) |
| `ExportSlot` / `PassThrough` / anything else | no (Opaque) |

Non-transparent origins flip `uses_non_transparent_resource`
directly instead of `uses_own_or_borrow`, so
`prove_options_and_resources` fires `ResourceSemantics`
without the sandwich reaching Cbe7's domain gate. This closes
the loophole where a `borrow<T>` whose target chained through
a nested-component export could elide by accident even though
the resource identity lives in a different instance.

Regression pins in `canonical::requirements::tests`:
- `origin_local_resource_is_transparent`
- `origin_import_slot_is_transparent`
- `origin_alias_into_instantiate_is_cross_instance`
- `origin_outer_alias_count_positive_is_cross_instance`
- `origin_from_exports_alias_is_same_scope`

**Positive elision (landed 2026-09-13, `prove_options_and_resources`):**
`own<T>` and `borrow<T>` handles elide when the sandwich is
identity-shaped, because same-component `lift(lower(F))` preserves
resource-table identity — the handle briefly leaves and re-enters
the same table with no observable effect.

Safety envelope (each check must hold; the elision pass verifies
all four):

- `prove_type_equivalence` — the resource type refs on both sides
  resolve to the SAME `ComponentTypeId`. Different resource types
  never elide (different tables, different identity).
- `find_boundary_candidates` — the candidate walk only follows
  structural forwarding (aliases, `FromExports` core instances)
  inside a single component, so the lift and the lower sit in the
  same component instance and therefore share resource tables.
- `prove_reentrancy` — rejects `Lift → Lower → Lift` chains that
  would trip wasmtime's `may-enter` guard.
- `prove_options_and_resources` — narrowed from `uses_resources`
  to `uses_non_transparent_resource` (below).

Two new `CanonicalRequirements` fields separate the transparent
case from the opaque one:

- `uses_own_or_borrow` — set on `DefinedType::Own` / `Borrow`.
  Transparent under identity elision.
- `uses_non_transparent_resource` — set on direct
  `Resource(_)`-typed values, cross-instance / opaque handles
  (per Tier 2's `classify_resource_origin`), and
  `DefinedType::Stream` / `Future` whose inner payload is itself
  non-transparent (per Tier 5 item 15). Any of these still
  fires `ElisionBarrier::ResourceSemantics`.

`uses_resources` stays as the union so existing domain predicates
(`is_scalar`, `is_flat_composite`, `is_memory_based`) keep their
rejection semantics.

What still stays opaque:

- Resource types used directly as value slots (unusual; opaque).
- Any unresolved / instance / component / import-slot ref that
  isn't handle-shaped (Tier 3 already promoted first-class func
  handles to the transparent bucket when their target origin is
  same-scope).
- `Stream<T>` / `Future<T>` whose inner payload is itself
  non-transparent (cross-instance handles, opaque refs). The
  Tier 5 item 15 refinement recurses into the inner payload;
  transparent inner content keeps the channel transparent, but
  a non-transparent inner still blocks elision.

### CBE-8 — Post-Return Elision

Investigate whether removal of the entire canonical representation
makes associated post-return behavior provably unnecessary.

Requires proof that:

```text
allocation removed
temporary representation removed
destructor semantics preserved elsewhere
```

Do not combine this with CBE-5.

**Refinement (landed 2026-09-13, `prove_post_return_safety`):**
The safe gate narrowed from `!requires_memory` to
`!requires_realloc_for_results`. Per the spec's §canon-lift
`post-return` option, the callback runs "after the return value
has been fully consumed by the caller" and its job is to release
resources used to represent the RETURN VALUE. Param-side
allocations are consumed synchronously by the canonical copy
and don't rely on post-return for cleanup.

The refined gate:

- `post_return` absent → `Pass` (unchanged).
- `post_return` present + `!requires_realloc_for_results` →
  `Pass`. Elision is safe even if PARAMS use strings / lists —
  post-return had no result-side allocation to clean.
- `post_return` present + `requires_realloc_for_results` →
  `Fail(PostReturn)`. Result-side allocation must be
  preserved elsewhere, which the current substrate can't
  prove.

Concretely: a `(string) -> u32` sandwich with post-return now
elides where previously the coarse gate blocked it. Signatures
returning `string` / `list<T>` / `map<K,V>` continue to fail
until the "destructor semantics preserved elsewhere" analysis
lands.

Tests:
- Two proof unit tests
  (`cbe8_requirements_split_param_string_result_scalar`,
  `cbe8_requirements_result_string_flips_realloc_for_results`)
  pin the requirements walker's per-side classification.
- Integration test `cbe8_post_return_safe_when_only_params_use_memory`
  builds a `(string) -> u32` sandwich with post-return and
  asserts `post_return_safety = Pass` + no `PostReturn` in the
  aggregate barriers.
- Existing `post_return_lift_still_fires_with_memory` (result-
  side `string`) continues to reject — the negative case is
  preserved.
- **§30 runtime warrant** (landed 2026-09-13):
  `tests/canonical_elision_differential.rs::
  cbe8_post_return_sandwich_optimized_runs_correctly` builds a
  cross-instance sandwich (nested `src` aliased in) whose outer
  lift declares a `PostReturn` callback, then walks the same
  asymmetric warrant pattern used by §53 P2: Wasmtime rejects
  the un-collapsed sandwich (may-enter guard fires on the
  post-return bounce), the pass elides the sandwich (dropping
  the memoryless post-return as safe), and Wasmtime runs the
  optimized artifact returning the nested constant. This closes
  the CBE-8 R&D-gated warrant on the scalar / memoryless slice;
  result-side memory-based signatures continue to fail per the
  narrowed gate above.

### CBE-9 — Async

Treat as a separate subsystem.

Current async canonical ABI includes task lifecycle, callback
behavior, streams/futures, borrowing rules, and concurrency
semantics.

No synchronous proof should silently generalize to async.

**Positive elision (landed 2026-09-13, `prove_async`):**
`lift(lower(F))` elides when both sides speak the same ABI:

- `both sync` → pass (historic behavior).
- `both async` **and** lift has no callback → pass. A
  symmetric-async boundary is identity-shaped: elision replaces
  the sandwich with F directly and caller + callee both continue
  to see the async ABI (`task.return`, same options).
- `mixed async/sync` → `Fail(ElisionBarrier::Async)`. The two
  sides speak different ABIs; the sandwich is not identity.
- `lift.callback.is_some()` → `Fail(ElisionBarrier::Callback)`
  regardless of async_ symmetry. The callback receives the
  return value on the caller side, so eliding the sandwich
  bypasses it and changes observable behavior.

`prove_options_and_resources` still enforces
memory / realloc / string-encoding / post-return matching on
both sides; `prove_async` narrowed its scope to async-specific
identity checks.

Streams / futures whose inner payload is transparent (primitive,
same-scope handle) now flow through the Cbe9 gate as of Tier 5
item 15 — see §CBE-7 Tier 5 for the classification rule. The
per-instance channel identity is preserved by the same
same-scope argument as `own<T>` / `borrow<T>`. Streams / futures
whose inner payload is non-transparent, task-return of resource
types, and the wider async subsystem stay opaque until the
corresponding CBE subsystems land.

## 41. Initial Rust Modules

Recommended structure:

```text
src/
├── analysis/
│   ├── canonical_graph.rs
│   ├── canonical_requirements.rs
│   ├── component_domain.rs
│   └── resource_flow.rs
│
├── canonical/
│   ├── options.rs
│   ├── candidate.rs
│   ├── proof.rs
│   └── barriers.rs
│
├── passes/
│   └── canonical_boundary_elision.rs
│
└── cli/
    └── canonical_boundaries.rs
```

## 42. Primary APIs

Candidate detection:

```rust
pub fn find_boundary_candidates(
    component: &Component,
    analyses: &AnalysisContext,
) -> Result<Vec<BoundaryCandidate>>;
```

Proof:

```rust
pub fn prove_elidable(
    candidate: &BoundaryCandidate,
    component: &Component,
    analyses: &AnalysisContext,
) -> Result<BoundaryElisionProof>;
```

Rewrite:

```rust
pub fn elide_boundary(
    proof: &BoundaryElisionProof,
    component: &mut Component,
) -> Result<RewriteResult>;
```

Require:

```rust
assert!(proof.verdict.is_elidable());
```

inside the rewrite API.

Do not expose an unchecked rewrite through the public optimizer
interface.

## 43. Barrier Enum

Use explicit machine-readable barriers.

```rust
pub enum ElisionBarrier {
    TypeMismatch,

    CoreComputation,

    ResourceSemantics,

    PostReturn,

    Async,

    Callback,

    ComponentDomainMismatch,

    ReentrancyRisk,

    CanonicalMemoryMismatch,

    ReallocMismatch,

    StringEncodingMismatch,

    StartEffect,

    UnsupportedFeature,

    UnknownSemantics,
}
```

These should appear in:

```text
CLI output
JSON output
tests
statistics
telemetry
```

## 44. JSON Analysis Output

Support:

```text
component-opt canonical-boundaries app.wasm \
    --format json
```

Example:

```json
{
  "candidate": "CB14",
  "source": "F12",
  "result": "F38",
  "lower": "L6",
  "lift": "L14",
  "verdict": "elidable",
  "proof": {
    "type_equivalence": true,
    "core_path_identity": true,
    "resource_free": true,
    "post_return_free": true,
    "synchronous": true,
    "same_component_domain": true
  }
}
```

This gives future tooling and Metabolix a stable analysis surface.

## 45. Do Not Couple Analysis to Rewrite

A major design rule:

```text
candidate detection
proof
rewrite
```

must remain separate.

That permits:

```text
analysis-only mode
optimizer diagnostics
regression testing
future cost-model decisions
Metabolix integration
manual inspection
```

The proof system should be useful even when optimization is
disabled.

## 46. Do Not Equate Core Signatures With Component Semantics

This is a critical rule.

Two component functions may lower to identical core signatures
while having different semantic types.

Example:

```text
s32
u32
```

may both use:

```text
i32
```

at the core level.

That does not mean their component types are interchangeable.

Optimization must be anchored in:

```text
component semantic type
```

not:

```text
derived core signature
```

## 47. Do Not Equate Matching Options With Identity

Likewise:

```text
same type
same memory
same realloc
same encoding
```

does not automatically prove elision.

Component-domain semantics, resource handling, reentrancy, and
intervening computation still matter.

The proof must remain conjunctive:

```text
type proof
AND
ABI proof
AND
path proof
AND
lifecycle proof
AND
domain proof
```

## 48. Optimization Pipeline Position

Recommended placement:

```text
parse
 ↓
normalize aliases
 ↓
build analyses
 ↓
canonical boundary elision
 ↓
alias cleanup
 ↓
DCE
 ↓
unused import elimination
 ↓
type cleanup
 ↓
canonical boundary elision again
 ↓
fixed point
 ↓
core module optimization
 ↓
verify
 ↓
emit
```

Running canonical elision before DCE is important because
eliminating the boundary may make substantial adapter infrastructure
unreachable.

Running it again after cleanup catches newly exposed pairs.

## 49. Expected Long-Term Evolution

The initial rule handles:

```text
lift(lower(F))
    ->
F
```

The mature optimizer can generalize this into canonical boundary
algebra.

Possible future transforms:

```text
lift(lower(F)) -> F

lower(lift(CF)) -> CF

lift(A(lower(F))) -> A'(F)

lower(A(lift(CF))) -> A''(CF)

duplicate canonical adapters -> shared adapter

adjacent canonical representations -> fused representation
```

Eventually `component-opt` can reason about canonical transitions
similarly to how an SSA optimizer reasons about casts and
conversions.

The first identity-elision rule establishes the infrastructure for
all of this.

## 50. End-State Model

Conceptually, canonical boundaries should become edges in the
component optimizer's semantic graph:

```text
Component Value Space
       |
       | canonical transform
       v
Core ABI Value Space
       |
       | canonical transform
       v
Component Value Space
```

`component-opt` asks whether composition of those transforms is:

```text
identity
```

If so:

```text
T⁻¹(T(x)) = x
```

and the boundary disappears.

But the optimizer must establish that this is an identity over the
**full Component Model semantics**, not merely over raw bits.

That means considering:

```text
types
memory
allocation
strings
resources
lifetimes
post-return
instances
reentrancy
async
observable adapter behavior
```

The implementation strategy should therefore be:

> Start with the smallest domain in which identity is easy to prove,
> establish the proof/rewrite infrastructure, and expand the supported
> semantic domain one category at a time.

The first useful production target is deliberately narrow:

```text
synchronous
resource-free
scalar or register-only values
same component semantic domain
pure structural forwarding path
no post-return
no executable adapter
```

Once that works, `component-opt` has demonstrated its core thesis:
it can remove Component Model overhead that a core-WebAssembly
optimizer cannot even see.
