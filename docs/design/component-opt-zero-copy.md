# Component IR Zero-Copy and WIT Boundary Optimization Design

**Status:** Implementation design (addendum to the Component-Opt Compiler Architecture)
**Target:** WasmOS Component IR / `component-opt` / `wasmos-componentc` (consumes CSIR from Phase 1; defines additional CEIR/analysis structure for Phases 5–7).
**Primary objective:** Make WIT an aggressively usable architectural abstraction, including on hot paths, by eliminating unnecessary canonical ABI transformations, copies, allocations, and component-boundary overhead.
**Relates to:** CSIR foundation (Phase 1, landed), CEIR lowering (Phase 2), composition (Phase 3), solver-guided optimization (see `component-opt-solver-planning.md`).

---

## 1. Design thesis

WIT specifies a **semantic interface contract**. It should not unnecessarily prescribe the physical representation or transport of values after components have been composed into an optimized artifact.

The compiler therefore treats:

```text
Component A
    ↓
WIT interface
    ↓
Component B
```

as a logical architecture.

It may compile to:

```text
A
 ↓
canonical ABI
 ↓
B
```

but it may also compile to:

```text
A ─────► B
```

provided the observable semantics remain equivalent.

The governing principle is:

> **Logical boundaries are defined by WIT. Physical boundaries are determined by compilation.**

For data movement specifically:

> **WIT determines value semantics and ownership. Component IR determines representation and transport.**

The canonical ABI remains the correctness baseline and fallback implementation. It is not necessarily the final execution strategy.

---

## 2. Goals

The subsystem SHALL:

- eliminate redundant lift/lower sequences;
- eliminate unnecessary copies across WIT boundaries;
- propagate values through multiple component boundaries without repeated materialization;
- preserve values in producer-native representations when consumers can accept them;
- support host-backed resources as zero-copy transport;
- exploit shared memory when explicitly available and legal;
- specialize adapters for statically known producer/consumer pairs;
- eliminate unnecessary allocations;
- forward scalars directly;
- optimize strings, lists, records, variants, options, results, tuples and resources;
- reason about ownership, borrowing, mutation, lifetime and escape;
- compose with inlining, devirtualization, DCE and other Component IR passes;
- retain canonical ABI fallback for every optimization;
- prove every transformation legal before applying it.

The subsystem SHALL NOT require developers to rewrite ordinary WIT interfaces as special zero-copy interfaces merely to obtain performance.

---

## 3. Non-goals

This is not an attempt to change WIT semantics.

It does not assume arbitrary shared linear memory between independent Wasm components.

It does not weaken component isolation merely for performance.

It does not erase capability, security, trust or externally observable boundaries unless explicitly permitted.

It does not guarantee zero-copy for every WIT value.

Most importantly:

> **Zero-copy is an optimization property, not an API promise.**

Applications remain correct when every optimization is disabled.

---

## 4. Optimization model

Consider:

```wit
interface source {
    get: func() -> list<u8>;
}

interface transform {
    process: func(data: list<u8>) -> list<u8>;
}

interface sink {
    store: func(data: list<u8>);
}
```

Naïve execution may effectively perform:

```text
Source
  produce
     ↓
  lower
     ↓
   copy
     ↓
   lift
     ↓
Transform
     ↓
  lower
     ↓
   copy
     ↓
   lift
     ↓
   Sink
```

Component IR should instead reason about the underlying value:

```text
                     %data
                       │
                ┌──────┴──────┐
                ▼             ▼
            Transform        Sink
```

If `Transform` merely reads the value and returns it unchanged, the compiler may discover that the same physical storage can survive the complete path.

The resulting execution could approach:

```text
Source ──%data──► Transform ──%data──► Sink
```

with no intermediate byte copying.

---

## 5. Required IR architecture

This capability requires Component IR to separate four concepts currently conflated by conventional ABI lowering:

```text
Semantic Value
      │
      ▼
Logical Representation
      │
      ▼
Physical Representation
      │
      ▼
Transport
```

These MUST remain independently representable.

### 5.1 Semantic value

Represents the WIT-level value:

```text
list<u8>
string
record
variant
resource
...
```

Example:

```text
%17 : wit.list<u8>
```

This is the identity upon which semantic reasoning operates.

---

## 6. Representation descriptors

Each value SHALL have a representation descriptor.

Conceptually:

```rust
enum Representation {
    Scalar(ScalarRep),

    Canonical {
        memory: MemoryId,
        layout: CanonicalLayout,
    },

    Native {
        owner: ComponentId,
        layout: LayoutId,
    },

    HostResource {
        resource: ResourceClass,
    },

    SharedMemory {
        region: RegionId,
        layout: LayoutId,
    },

    Virtual {
        recipe: MaterializationRecipe,
    },
}
```

`Virtual` is important.

A value whose semantic contents are known does not necessarily need physical materialization yet.

For example:

```text
record {
    x: u32,
    y: u32
}
```

can remain:

```text
VirtualRecord(%x, %y)
```

until something actually requires canonical memory.

This enables scalar replacement across component boundaries.

---

## 7. Transport descriptors

Transport is distinct from representation.

```rust
enum Transport {
    Direct,
    CanonicalAbi,
    Borrow,
    Move,
    HostHandle,
    SharedRegion,
    Materialize,
}
```

Thus:

```text
Semantic: list<u8>
Representation: HostResource(buffer #57)
Transport: HostHandle
```

is fundamentally different from:

```text
Semantic: list<u8>
Representation: Canonical(memory=guest_B)
Transport: CanonicalAbi
```

even though both satisfy the same WIT contract.

---

## 8. Ownership model

Zero-copy optimization depends upon ownership analysis.

Every aggregate/reference-like value SHALL carry abstract ownership state.

Suggested lattice:

```rust
enum Ownership {
    Unique,
    SharedRead,
    BorrowedRead,
    BorrowedWrite,
    Moved,
    Escaped,
    Unknown,
}
```

The exact implementation can be richer, but the analysis must establish at minimum:

```text
many readers
    XOR
one writer
```

for aliases capable of observing mutation.

This is conceptually Rust-like but is an optimization analysis, not a new source-language type system.

---

## 9. Value identity

The optimizer needs identity independent of ABI representation.

Introduce:

```rust
ValueIdentity(u32)
```

Example:

```text
%a = produce()        identity #42
%b = lower %a         identity #42
%c = lift %b          identity #42
%d = pass %c          identity #42
```

All four SSA values may denote different representations of the same semantic object.

This enables optimization to recognize:

```text
lower(lift(lower(x)))
```

as transformations of one object rather than unrelated values.

---

## 10. Region model

Every storage-backed value belongs to a region.

Examples:

```text
GuestMemory(component A)
GuestMemory(component B)
HostHeap
SharedRegion(7)
ImmutableImage(3)
ResourceStorage(42)
```

Represent:

```rust
struct Region {
    id: RegionId,
    kind: RegionKind,
    readable_by: AuthoritySet,
    writable_by: AuthoritySet,
    lifetime: LifetimeClass,
}
```

The region model determines whether direct access is legal.

---

## 11. Lifetime analysis

Every borrowed or storage-backed value requires lifetime information.

The analysis needs to determine:

```text
creation
   │
   ├── use
   ├── use
   ├── borrow
   │    └── use
   └── last use
```

At minimum compute:

- definition point;
- use set;
- last use;
- escape status;
- ownership transfers;
- possible asynchronous retention;
- callback retention;
- resource retention.

A value cannot remain borrowed if a consumer may retain it beyond the producer's valid lifetime.

---

## 12. Escape analysis

Values SHALL be marked escaped when they can outlive the compiler-controlled execution region.

Escape examples include:

```text
store in persistent resource
return through unknown dynamic interface
send to another thread
enqueue asynchronously
store globally
cross opaque FFI
unknown host callback
```

Escape does not necessarily force a copy, but it restricts optimization.

Suggested states:

```text
NoEscape
ComponentEscape
HostEscape
GlobalEscape
UnknownEscape
```

---

## 13. Mutation analysis

The compiler needs explicit read/write behavior.

For every relevant operation derive:

```text
Read
Write
ReadWrite
Consume
Retain
Unknown
```

For a path:

```text
A → B → C → D
```

if:

```text
B = Read
C = Read
D = Consume
```

the original storage can potentially flow all the way to D.

If instead:

```text
B = Write
C = Read
```

the compiler must prove exclusivity or introduce materialization/copy-on-write.

---

## 14. Materialization points

Canonical ABI lowering should become a **materialization operation**, not something automatically performed at every logical boundary.

Represent explicitly:

```text
%canonical = materialize.canonical %value
```

This operation becomes movable.

Initially:

```text
produce
 ↓
materialize
 ↓
B
 ↓
materialize
 ↓
C
```

Optimization can transform this into:

```text
produce
 ↓
B
 ↓
C
 ↓
materialize
```

or eliminate materialization entirely.

This is analogous to delaying spills or object materialization in optimizing compilers.

---

## 15. Core optimization passes

These should form a coherent subsystem rather than independent peepholes.

### 15.1 Canonical adapter simplification

Recognize:

```text
lower T
lift T
```

and eliminate the pair when layouts and semantics permit.

Before:

```text
%x1 = canon.lower %x
%x2 = canon.lift %x1
call @foo(%x2)
```

After:

```text
call @foo(%x)
```

This should be one of the earliest transformations.

---

### 15.2 Scalar forwarding

Primitive WIT values should normally require no memory round-trip.

Applicable to:

```text
bool
u8..u64
s8..s64
f32/f64
char
enum discriminants
flags
resource handles
```

Transform:

```text
lower scalar
ABI argument
lift scalar
```

into direct SSA propagation wherever possible.

---

## 16. Aggregate scalar replacement

Small records and tuples can frequently remain SSA values.

Example:

```wit
record point {
    x: f64,
    y: f64,
}
```

Rather than:

```text
allocate 16 bytes
store x
store y
pass pointer
load x
load y
```

use:

```text
%x
%y
```

directly across the optimized boundary.

This is conventional scalar replacement extended across Component Model boundaries.

---

## 17. String/list forwarding

Strings and lists are the most important zero-copy targets.

Represent internally as something conceptually equivalent to:

```rust
struct SliceValue {
    region: RegionId,
    offset: Value,
    length: Value,
    encoding: Encoding,
    ownership: Ownership,
}
```

If producer and consumer can legally access the same region:

```text
(pointer, length)
```

can be forwarded directly.

Otherwise the compiler chooses another representation.

---

## 18. Host-backed bulk data

For WasmOS, this should be a first-class optimization strategy.

Large values may be represented as:

```text
HostResource(BufferId)
```

Components manipulate opaque resource handles.

Pipeline:

```text
A
 │
 │ handle #71
 ▼
B
 │
 │ handle #71
 ▼
C
```

No bulk data movement occurs while components operate on the resource abstractly.

If C eventually requires bytes:

```text
HostResource
      ↓
materialize into C memory
      ↓
C
```

There is one copy rather than one copy per boundary.

This is particularly valuable for:

- database pages;
- Arrow buffers;
- imaging;
- network payloads;
- compressed objects;
- model tensors;
- filesystem blocks;
- serialized messages.

---

## 19. Transitive zero-copy propagation

This is the critical optimization.

Do not optimize individual calls independently.

Given:

```text
A → B → C → D → E
```

construct a **representation-flow graph** for every semantic object.

Example:

```text
Identity #42

A produces
   │
   ▼
B reads
   │
   ▼
C forwards
   │
   ▼
D reads
   │
   ▼
E consumes
```

The optimizer determines the cheapest legal representation for the entire path.

This converts copy elimination from a local optimization into a graph optimization problem.

---

## 20. Representation-flow graph

Introduce an analysis graph:

```rust
struct RepresentationFlowGraph {
    objects: Vec<SemanticObject>,
    edges: Vec<FlowEdge>,
}
```

A flow edge contains:

```rust
struct FlowEdge {
    from: UseSite,
    to: UseSite,
    semantic_type: WitType,
    required_access: AccessMode,
    accepted_representations: RepresentationSet,
    boundary: BoundaryProperties,
}
```

The optimizer can then solve:

> What representation minimizes total conversion and transport cost while satisfying every edge constraint?

This fits directly into the broader Component IR optimization framework.

---

## 21. Representation selection as optimization

Suppose three possible representations exist:

```text
Canonical(A)
HostBuffer
Canonical(C)
```

Transitions have costs:

```text
Canonical(A) → HostBuffer   = C1
HostBuffer    → Canonical(C) = C2
Canonical(A) → Canonical(C) = C3
```

Component IR should eventually use its cost framework to minimize:

```text
Σ conversion costs
+ Σ copy costs
+ Σ allocation costs
+ Σ boundary costs
```

subject to semantic constraints.

Initially this can be deterministic heuristics.

Later it can use the optimization machinery already designed — including solver-assisted decisions where worthwhile (see `component-opt-solver-planning.md`).

---

## 22. Copy-on-write

Mutation should not automatically destroy zero-copy opportunities.

Example:

```text
A produces X
     │
 ┌───┴────┐
 ▼        ▼
B reads   C writes
```

Instead of eagerly duplicating X, represent:

```text
SharedRead(X)
```

and materialize a private copy only if C actually performs a mutation.

Conceptually:

```text
COW(X)
```

This should initially be restricted to cases where runtime support is cheap and predictable.

---

## 23. Cross-component inlining

Inlining dramatically increases the effectiveness of zero-copy analysis.

Before:

```text
A
 ↓ WIT
B
 ↓ WIT
C
```

After inlining B:

```text
A
 ↓
B-body
 ↓
C
```

The compiler may discover that B only:

```text
reads metadata
forwards buffer
```

which exposes:

```text
A ─────────buffer─────────► C
       │
       └── metadata read
```

Inlining therefore needs to invalidate/recompute representation-flow analysis.

---

## 24. Pass interaction

The pass manager should expect this sequence:

```text
Devirtualization
      ↓
Boundary specialization
      ↓
Inlining
      ↓
Ownership analysis
      ↓
Representation propagation
      ↓
Adapter elimination
      ↓
Copy elimination
      ↓
Allocation elimination
      ↓
DCE
      ↓
new opportunities?
      └──────────────► repeat
```

Do not implement zero-copy as one terminal pass.

It belongs inside the optimization fixed-point process.

---

## 25. Boundary classification

Not every WIT boundary is erasable.

Each boundary SHALL carry optimization policy.

Suggested model:

```rust
enum BoundaryClass {
    Logical,
    Dynamic,
    Isolation,
    Capability,
    Observability,
    External,
}
```

### Logical

Pure architectural abstraction.

Aggressively optimize.

### Dynamic

Implementation may change dynamically.

Limited specialization.

### Isolation

Boundary intentionally provides fault/security isolation.

Do not erase isolation semantics.

### Capability

Crossing performs authority mediation.

Transport may be optimized, but capability checks must survive.

### Observability

Instrumentation/tracing semantics require boundary visibility.

### External

ABI-visible or independently deployed boundary.

Preserve externally observable behavior.

This prevents `component-opt` from turning a performance optimization into a security bug.

---

## 26. Capability preservation

A crucial WasmOS requirement:

```text
zero-copy != shared authority
```

If A owns a host-backed buffer and B receives read authority, optimization must not accidentally give B writable access simply because both refer to the same storage.

Represent access independently:

```text
Buffer #42

A: read/write
B: read
C: read
```

Physical identity can be shared while capabilities differ.

This should integrate with WasmOS's broader capability model.

---

## 27. Memory safety invariants

Every transformation MUST establish:

### Lifetime safety

Storage remains alive for every use.

### Access safety

Consumer has authority to access the region.

### Mutation safety

No prohibited concurrent/aliased mutation exists.

### Representation safety

Consumer understands the physical layout.

### Encoding safety

Strings and encoded data satisfy required encoding semantics.

### Alignment safety

Direct references meet consumer alignment requirements.

### Bounds safety

All forwarded slices remain in-bounds.

### Semantic equivalence

Observable WIT behavior remains unchanged.

Failure of any proof causes fallback.

---

## 28. Optimization legality API

Do not bury legality checks in individual passes.

Provide shared queries:

```rust
fn can_forward(
    value: ValueId,
    from: UseSite,
    to: UseSite,
) -> Forwardability;

fn can_borrow(
    value: ValueId,
    consumer: UseSite,
    mode: AccessMode,
) -> Borrowability;

fn can_elide_materialization(
    materialization: OpId,
) -> bool;

fn can_share_representation(
    producer: ValueId,
    consumer: UseSite,
) -> RepresentationCompatibility;
```

Return reasons rather than booleans where useful:

```rust
enum Forwardability {
    Yes,
    No(ForwardBlocker),
}
```

This is important for diagnostics.

---

## 29. Optimization remarks

`component-opt` should explain what happened.

For example:

```text
remark: eliminated canonical ABI adapter
  interface: wasmos:storage/read
  function: read
  reason: producer/consumer layouts compatible

remark: propagated host buffer through 4 WIT boundaries
  semantic object: #481
  bytes: 4,194,304
  copies eliminated: 3

missed: zero-copy forwarding
  interface: foo:bar/process
  reason: consumer may retain borrowed value

missed: representation fusion
  reason: capability boundary requires materialization
```

This will be invaluable when validating the system.

---

## 30. Optimization statistics

Expose metrics such as:

```text
wit_boundaries_total
wit_boundaries_eliminated

canonical_lifts_total
canonical_lifts_eliminated

canonical_lowers_total
canonical_lowers_eliminated

copies_total
copies_eliminated

bytes_copied_before
bytes_copied_after

allocations_before
allocations_after

host_handle_forwardings
shared_region_forwardings

materializations_before
materializations_after
```

And particularly:

```text
estimated_bytes_saved
```

For bulk-data workloads this may become one of the most meaningful compiler metrics.

---

## 31. IR example

Initial Component IR:

```text
func @pipeline() {
    %a = call @source.read()
        : wit.list<u8>

    %b = canon.lower %a
        into memory(@transform)

    %c = canon.lift %b
        : wit.list<u8>

    %d = call @transform.inspect(%c)

    %e = canon.lower %c
        into memory(@sink)

    %f = canon.lift %e
        : wit.list<u8>

    call @sink.write(%f)
}
```

After semantic identity analysis:

```text
%a identity=#17
%b identity=#17
%c identity=#17
%e identity=#17
%f identity=#17
```

After ownership analysis:

```text
source.read       produces unique #17
transform.inspect borrows-read #17
sink.write        consumes #17
```

After representation selection:

```text
#17 representation = host-buffer
```

Final optimized IR:

```text
func @pipeline() {
    %a = call @source.read_buffer()
        : host.buffer

    call @transform.inspect_borrowed(%a)

    call @sink.write_owned(%a)
}
```

Architecturally, the original WIT interfaces still define the system.

Physically, the canonical ABI data movement has disappeared.

---

## 32. Shared-memory extension

Where WasmOS provides explicit shared-memory semantics, introduce:

```text
SharedRegion
```

as another representation candidate.

This must **not** be inferred merely because two components happen to execute in the same process.

Shared access must be an explicit property of the execution environment.

Then:

```text
A writes [offset,length] in region R
B receives borrow(R, offset, length)
```

can provide true guest-to-guest zero-copy.

The optimizer must still preserve:

```text
access rights
lifetimes
synchronization
mutation rules
```

Shared memory is therefore a transport mechanism, not an excuse to abandon Component Model semantics.

---

## 33. Strings

Strings require special treatment because canonical ABI string semantics include encoding.

Track:

```rust
enum StringEncoding {
    Utf8,
    Utf16,
    Latin1Utf16,
    Unknown,
}
```

Zero-copy is possible only when producer representation is compatible with consumer requirements.

Otherwise:

```text
transcode
```

becomes a required materialization operation.

Encoding knowledge should propagate through the IR.

This can eliminate repeated validation/transcoding just as representation analysis eliminates copies.

---

## 34. Variants/options/results

These should remain virtual whenever possible.

For:

```wit
result<list<u8>, error>
```

represent:

```text
Variant {
    discriminant,
    payload
}
```

rather than immediately laying it out in memory.

This allows:

```text
discriminant forwarding
payload forwarding
```

independently.

A large `list<u8>` payload can therefore remain a host resource even though it is wrapped in several WIT aggregate types.

---

## 35. Resources

Resources are naturally compatible with this architecture because they already provide indirection.

Component IR should aggressively recognize when a large value would otherwise bounce through canonical representations but already has a resource-backed physical identity.

Avoid transformations like:

```text
resource
 → bytes
 → resource
 → bytes
```

when the semantic operation merely forwards the underlying object.

---

## 36. Dynamic boundaries

For dynamically selected components:

```text
A → interface I → {B,C,D}
```

full specialization may be impossible.

However, use guarded specialization:

```text
if target == B:
    optimized representation path
else:
    canonical ABI fallback
```

This should only be introduced where profile/cost information justifies code growth.

---

## 37. Profile-guided optimization

Eventually gather:

```text
boundary call frequency
value sizes
representation frequencies
target distributions
copy sizes
allocation costs
```

A boundary called ten times with 32-byte values does not deserve heroic optimization.

A boundary carrying 50 MB images thousands of times does.

Cost should approximately reflect:

```text
benefit =
    call_frequency
  × bytes_per_call
  × eliminated_transfers
```

This gives the optimizer a rational prioritization model.

---

## 38. Correctness strategy

This subsystem needs unusually aggressive differential testing because optimization bugs can manifest as subtle memory corruption.

For every optimization test:

```text
unoptimized artifact
       │
       ├── same inputs
       │
optimized artifact
       │
       ▼
compare observable behavior
```

Compare:

- return values;
- traps;
- resource state;
- side effects;
- capability decisions;
- memory-visible results where applicable.

---

## 39. Property testing

Generate WIT types recursively:

```text
scalar
list<T>
option<T>
result<T,E>
record {...}
variant {...}
tuple<...>
```

Generate random producer/consumer graphs and compare optimized versus canonical execution.

Especially target:

```text
nested aggregates
empty lists
huge lists
aliasing
mutation
early traps
multiple readers
ownership transfer
retention
callbacks
dynamic dispatch
```

---

## 40. Fuzz the ownership analysis

Ownership/lifetime reasoning deserves a dedicated fuzzing harness.

Generate operation sequences:

```text
create
borrow-read
borrow-read
consume
```

and pathological sequences:

```text
create
borrow-read
write
retain
destroy
read
```

The optimizer must either prove safety or decline optimization.

Incorrect optimization is unacceptable; missed optimization is merely a performance bug.

---

## 41. Differential canonical ABI oracle

Treat conventional canonical ABI execution as the semantic oracle.

For an optimization candidate:

```text
Canonical execution
        vs
Optimized execution
```

must remain equivalent.

This gives us a very useful development rule:

> **The canonical ABI is the reference implementation; Component IR is the optimizing implementation.**

That sharply reduces ambiguity during implementation.

---

## 42. Compiler pipeline integration

Recommended initial pipeline:

```text
Component ingestion
        ↓
WIT semantic lowering
        ↓
Component IR construction
        ↓
Call graph
        ↓
Boundary classification
        ↓
Devirtualization
        ↓
Inlining / specialization
        ↓
Semantic identity analysis
        ↓
Escape analysis
        ↓
Ownership analysis
        ↓
Region/lifetime analysis
        ↓
Representation-flow graph
        ↓
Representation selection
        ↓
Materialization sinking
        ↓
Adapter fusion
        ↓
Copy elimination
        ↓
Allocation elimination
        ↓
DCE
        ↓
Cost evaluation
        ↓
repeat profitable pass groups
        ↓
Physical lowering
        ↓
Canonical ABI fallback lowering
        ↓
Core Wasm
```

Importantly, **canonical ABI lowering should occur late**.

If we lower everything eagerly into pointer manipulation and copies, we've destroyed much of the semantic information required to optimize it again.

---

## 43. Phase 1 implementation

Do not begin with shared memory.

Start with transformations that have strong payoff and straightforward legality.

### Phase 1 — Semantic infrastructure

Implement:

```text
ValueIdentity
BoundaryClass
Region
Ownership
AccessMode
Representation
Materialization
```

Build analysis dumps and diagnostics before aggressive rewriting.

---

## 44. Phase 2 — Canonical adapter elimination

Implement:

```text
lift/lower fusion
scalar forwarding
dead adapter elimination
redundant canonical conversion elimination
```

This establishes the transformation framework.

---

## 45. Phase 3 — Aggregate virtualization

Implement:

```text
record scalar replacement
tuple scalar replacement
variant virtualization
option/result virtualization
```

Measure allocation and memory traffic reductions.

---

## 46. Phase 4 — Host-resource propagation

This is likely the first major WasmOS payoff.

Implement:

```text
host buffer representation
borrowed host buffer
owned host buffer
handle propagation
late guest materialization
```

Target real workloads:

```text
DuckDB
SQLite
Zenoh
filesystem
networking
imaging
```

This provides meaningful zero-copy without requiring speculative shared-memory machinery.

---

## 47. Phase 5 — Transitive representation optimization

Build the full representation-flow graph.

Optimize across:

```text
A → B → C → D
```

rather than individual calls.

Introduce cost-based representation selection.

At this point, "zero-copy WIT pipeline" becomes a genuine compiler capability rather than a collection of local tricks.

---

## 48. Phase 6 — Shared-region support

Only after the previous model is stable:

```text
SharedRegion
borrow permissions
lifetime enforcement
synchronization model
guest-access validation
```

Because representation selection already exists, shared memory simply becomes another candidate physical representation.

---

## 49. Phase 7 — PGO and solver-assisted selection

Add:

```text
hot-path information
value-size histograms
target distributions
conversion costs
memory pressure
code-size penalties
```

Then allow the broader optimization framework to choose among competing representations.

For complicated pipelines, this can eventually be formulated as:

```text
minimize total execution cost

subject to:
    ownership constraints
    representation compatibility
    isolation constraints
    capability constraints
    lifetime constraints
```

That is an appropriate place for the solver-guided optimization machinery (see `component-opt-solver-planning.md`); it does **not** need to complicate the first implementation.

---

## 50. Acceptance criteria

The first production-worthy version should demonstrate all of the following.

A WIT-mediated scalar call:

```text
A → B
```

compiles to effectively the same physical calling sequence as an equivalent direct call where semantics permit.

A small WIT record passed between statically composed components does not require memory materialization when its fields can remain SSA values.

A large buffer traveling:

```text
A → B → C → D
```

where B and C merely inspect/forward it performs **at most one necessary bulk transfer**, rather than one transfer per WIT boundary.

Host-backed resources survive multiple logical WIT boundaries without copying their payload.

A capability/isolation boundary remains semantically intact despite representation optimization.

Disabling all Component IR optimizations produces equivalent behavior through ordinary canonical ABI paths.

And:

```text
component-opt --remarks
```

can explain both successful and rejected zero-copy transformations.

---

## 51. Architectural consequence

Once this machinery works, deliberately change how WasmOS is designed.

Today there is a temptation to ask:

> Is this interface hot enough that WIT will cost too much?

That question should gradually disappear.

The architectural question should instead be:

> **Is this conceptually a component interface?**

If yes, define it in WIT.

For example, there should be nothing inherently objectionable about:

```text
application
    ↓ WIT
query planner
    ↓ WIT
storage
    ↓ WIT
cache
    ↓ WIT
transport
```

even if that path is extremely hot.

The unoptimized architecture can remain maximally explicit while the optimized execution graph becomes:

```text
application
     │
     ├── inlined planner
     │
     ▼
 storage/cache fused path
     │
     └──────────────► transport
```

with values remaining in registers, SSA aggregates, host resources, or shared regions for as long as possible.

That gives WasmOS something considerably more valuable than "fast WIT": **abstraction becomes substantially independent of physical execution strategy.**

The developer gets to componentize according to architecture, capabilities, substitutability and semantics. `component-opt` gets to decide which of those abstractions deserve to physically exist in the final program.

That should be treated as one of the primary objectives of the Component IR compiler:

> **Make the cleanest WIT architecture the default source architecture, then compile away its unnecessary physical cost.**
