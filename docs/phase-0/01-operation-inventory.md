# 01 — Component Model Operation Inventory

Reference-quality enumeration of every semantic operation performed by a
Component Model runtime, from `component.wasm` bytes to a running,
callable component. Assembled from the current authoritative sources on
`main`:

- [Explainer.md](https://github.com/WebAssembly/component-model/blob/main/design/mvp/Explainer.md)
- [Binary.md](https://github.com/WebAssembly/component-model/blob/main/design/mvp/Binary.md)
- [CanonicalABI.md](https://github.com/WebAssembly/component-model/blob/main/design/mvp/CanonicalABI.md)
- [WIT.md](https://github.com/WebAssembly/component-model/blob/main/design/mvp/WIT.md)

Legend:

- `touches engine?` — the operation must call a core-Wasm engine primitive
  (compile / instantiate / call / memory / table / global). If **no**, the
  operation is pure metadata / plan manipulation and is a candidate to run
  entirely inside guest Wasm.
- `defer?` — the operation is Preview-3 async (🔀), threads (🧵), shared-
  everything threads (🧵②), GC-ABI, or 🪙-gated (values/start) and may be
  deferred safely from a v0.1 sync target.

Classification of each row (guest-only / host-only / guest-orchestrated /
unresolved) is in [02-classification.md](02-classification.md).

---

## Inventory A — Component-level operations

### A.1 Decoding

| op | description | touches engine? | defer? | source |
|---|---|---|---|---|
| decode-preamble | Read component magic + version + layer byte; branch component vs core module | no | no | Binary.md §Component Definitions |
| decode-custom-section (id 0) | Ignorable metadata; producers / name / dwarf | no | no | Binary.md §Custom (id 0) |
| decode-core-module-section (id 1) | Read exactly one embedded core module blob per occurrence into core-module index space | no | no | Binary.md §Core Module (id 1) |
| decode-core-instance-section (id 2) | Read `core:instance*` entries (`instantiate` or `inline-export`) | no | no | Binary.md §Core Instance (id 2) |
| decode-core-type-section (id 3) | Read `core:type*` (functypes, moduletypes) | no | no | Binary.md §Core Type (id 3) |
| decode-component-section (id 4) | Read exactly one nested component blob per occurrence into component index space | no | no | Binary.md §Component (id 4) |
| decode-instance-section (id 5) | Read component-`instance*` (`instantiate` or `inline-export`) | no | no | Binary.md §Instance (id 5) |
| decode-alias-section (id 6) | Read alias declarations (outer / export / core-export) | no | no | Binary.md §Alias (id 6) |
| decode-type-section (id 7) | Read component-`type*` (`deftype`: `defvaltype`, `functype`, `componenttype`, `instancetype`, `resourcetype`) | no | no | Binary.md §Type (id 7); Explainer.md §Type Definitions |
| decode-canon-section (id 8) | Read `canon*` bindings (lift / lower / built-ins) | no | no | Binary.md §Canonical (id 8) |
| decode-start-section (id 9) | Read at most one component-level start (🪙-gated: value-typed args + results) | no | yes (🪙) | Binary.md §Start (id 9); Explainer.md §Start Definitions |
| decode-import-section (id 10) | Read `importdecl*` (name + externdesc) | no | no | Binary.md §Import (id 10) |
| decode-export-section (id 11) | Read `exportdecl*` (sortidx + optional externdesc) | no | no | Binary.md §Export (id 11) |
| decode-value-section (id 12) | Read `value*` definitions (🪙-gated inline / imported values) | no | yes (🪙) | Binary.md §Value (id 12) |

### A.2 Validation

| op | description | touches engine? | defer? | source |
|---|---|---|---|---|
| validate-section-order | Enforce fixed section-id ordering / repetition rules | no | no | Binary.md §Component Definitions |
| validate-acyclic-defs | Definitions may only reference *preceding* definitions | no | no | Explainer.md §Component Definitions |
| validate-index-spaces | Bounds-check every `sortidx` against its own space (13 spaces total) | no | no | Explainer.md §Index Spaces |
| validate-core-type | Type-check core `moduletype` internally (import/export subtyping) | no | no | Explainer.md §Type Definitions |
| validate-component-type | Type-check component `deftype`, including `instancetype` / `componenttype` well-formedness | no | no | Explainer.md §Type Definitions |
| validate-canonopt-consistency | `(memory M)`, `(realloc R)`, `(post-return P)` must reference the same core instance's exports; encoding is well-formed | no | no | Explainer.md §Canonical Definitions |

### A.3 Aliases and type identity

| op | description | touches engine? | defer? | source |
|---|---|---|---|---|
| resolve-alias-outer | De-Bruijn `outer i j` lookup into enclosing component scope; restricted sorts only (core module, core type, component, type) | no | no | Explainer.md §Alias Definitions |
| resolve-alias-export | Project a named export of a component-instance into current index space; must match sort | no | no | Explainer.md §Alias Definitions |
| resolve-alias-core-export | Project a named export of a core-instance (func / table / memory / global / tag / type / module / instance) | no | no | Explainer.md §Alias Definitions |
| enforce-outer-resource-restriction | Outer aliases cannot capture resource types or types containing resources (avoidance) | no | no | Explainer.md §Type Definitions / Alias Definitions |
| track-type-identity-structural | Non-resource types compared by AST equality after despecialization | no | no | Explainer.md §Type Checking; CanonicalABI.md §Despecialization |
| track-resource-generativity | Every `resource` def and every fresh instantiation of a component owning one produces a new type identity | no | no | Explainer.md §Type Definitions (resourcetype) |
| track-abstract-type-freshness | Each imported `(type (sub resource))` yields a fresh ∀-type; each exported `(sub resource)` yields a fresh ∃-type | no | no | Explainer.md §Type Definitions / §Import and Export Definitions |
| assign-fresh-resource-type-id | On each new component instantiation, mint fresh generative type ids for its resource defs | no | no | Explainer.md §Type Definitions |

### A.4 Import / export matching

| op | description | touches engine? | defer? | source |
|---|---|---|---|---|
| match-import-func | Compare provided functype against declared functype (parameter / result named-tuple subtyping) | no | no | Explainer.md §Import and Export Definitions |
| match-import-value | Check value bound (`eq` or type) against provided value | no | yes (🪙) | Explainer.md §Value Definitions |
| match-import-type | Check `eq` (structural equality) or `sub resource` (accepts any resource) | no | no | Explainer.md §Type Definitions |
| match-import-instance | Instance-type subtyping: exports ⊇ declared, imports ⊆ declared, order/attributes ignored | no | no | Explainer.md §Instance Definitions |
| match-import-component | Component-type subtyping: symmetric to instance | no | no | Explainer.md §Component Definitions |
| match-import-module | Core module-type structural match (two-level import namespace) | no | no | Explainer.md §Core Definitions |
| type-substitute-with-args | Replace abstract type parameters with the concrete types supplied by `with` at instantiation | no | no | Explainer.md §Instance Definitions |
| collect-exports | Build the exported dictionary from the `sortidx` / `externdesc` pairs | no | no | Explainer.md §Import and Export Definitions |
| trap-on-unresolved-import | If instantiation is attempted with missing / mistyped import, refuse (host contract) | no | no | Explainer.md §Import and Export Definitions |

### A.5 Core-engine touchpoints (instantiation)

| op | description | touches engine? | defer? | source |
|---|---|---|---|---|
| compile-core-module | Hand embedded core module bytes to core engine → produce module handle | **yes** (compile) | no | Explainer.md §Core Definitions |
| assemble-core-imports | Build the two-level import object for a core instance from prior core-instances / aliases | no | no | Explainer.md §Instance Definitions |
| instantiate-core-module | Core-engine instantiate; runs core `start`; produces core instance with memory / table / globals / funcs | **yes** (instantiate) | no | Explainer.md §Instance Definitions |
| create-inline-core-instance | Synthesize a core "instance" from an explicit `(export "name" (sort idx))*` list | no | no | Explainer.md §Instance Definitions |

### A.6 Canonical binding (metadata; no engine calls at bind time)

| op | description | touches engine? | defer? | source |
|---|---|---|---|---|
| canon-lift-bind | Bind a core func + options (memory, realloc, post-return, string-encoding, async, callback) → component func | no | no | Explainer.md §Canonical Definitions; CanonicalABI.md §canon lift |
| canon-lower-bind | Bind a component func + options → core func | no | no | Explainer.md §Canonical Definitions; CanonicalABI.md §canon lower |
| canon-resource-new-bind | Bind a `resource.new` core func against a resource type | no | no | Explainer.md §Canonical Definitions |
| canon-resource-drop-bind | Bind a `resource.drop` core func (may invoke dtor at call time) | no | no | Explainer.md §Canonical Definitions |
| canon-resource-rep-bind | Bind a `resource.rep` core func | no | no | Explainer.md §Canonical Definitions |

### A.7 Component instantiation (metadata plumbing)

| op | description | touches engine? | defer? | source |
|---|---|---|---|---|
| instantiate-component | Build a component instance record from module instances + canon wrappers + aliases + type substitutions | no (metadata) | no | Explainer.md §Instance Definitions |
| create-inline-component-instance | Synthesize a component instance from explicit `(export "name" (sort idx))*` list | no | no | Explainer.md §Instance Definitions |
| instantiate-nested-component | Recursively run this whole pipeline for a nested `component` at instantiation site | mixed | no | Explainer.md §Component Definitions |

### A.8 Runtime execution

| op | description | touches engine? | defer? | source |
|---|---|---|---|---|
| invoke-component-start | Call the component-level start with lifted value args; bind results into value index space | **yes** (call) | yes (🪙) | Explainer.md §Start Definitions |
| call-lifted-export | Runtime: host → component call goes through `canon lift` (allocates task, backpressure gate under async) | **yes** (call, mem, realloc) | no | CanonicalABI.md §canon lift |
| call-lowered-import | Runtime: guest → component-import call goes through `canon lower` | **yes** (call, mem, realloc) | no | CanonicalABI.md §canon lower |
| invoke-realloc | Callee-allocation of outbound linear-memory buffers during lift / lower | **yes** (call) | no | CanonicalABI.md §Lifting and Lowering Context; Explainer.md §Canonical ABI Options |
| invoke-post-return | After a lifted call returns, run the optional post-return core func for cleanup | **yes** (call) | no | CanonicalABI.md §canon lift; Explainer.md §Canonical ABI Options |
| invoke-resource-dtor | On drop of an owned handle whose defining component is still alive, call its `dtor` core func | **yes** (call) | no | Explainer.md §Type Definitions (resourcetype); CanonicalABI.md §Resource State |

### A.9 Resource semantics (guest-side data structures)

| op | description | touches engine? | defer? | source |
|---|---|---|---|---|
| resource-table-alloc | Insert `(rep, owning-instance)` into per-instance resource table; return `i32` handle | no (guest data) | no | CanonicalABI.md §Table State / §Resource State |
| resource-table-transfer | Move own / borrow across component boundary: allocate handle in receiver table, adjust `num_lends` | no (guest data) | no | CanonicalABI.md §Resource State |
| resource-borrow-scoping | Track `num_lends` per own-handle so `resource.drop` traps if borrows outlive it | no | no | CanonicalABI.md §Resource State |
| enforce-borrow-return | Trap if any borrow handle is still live when a task returns | no | no | CanonicalABI.md §canon lift / task.return |

### A.10 Host boundary and deferred features

| op | description | touches engine? | defer? | source |
|---|---|---|---|---|
| host-embedding-boundary | Turning the outer component's exports into a host-callable table (implementation-defined) | mixed | no | CanonicalABI.md §Embedding |
| async-task-scheduler 🔀 | Run-queue, backpressure, waitable-sets, subtasks; entire async runtime | mixed | **yes (🔀)** | CanonicalABI.md §Concurrency / §Runtime State |
| thread-scheduler 🧵 | Explicit thread spawn / suspend / resume machinery | mixed | **yes (🧵)** | CanonicalABI.md §Stack Switching / §Threads |
| shared-everything-threads 🧵② | Shared linear memory + atomic ops (Preview 3 addendum) | mixed | **yes (🧵②)** | CanonicalABI.md §Threads |
| gc-abi-adaptations | Any lifting / lowering targeting Wasm GC references (not in current MVP) | n/a | **yes** | not in MVP core spec |

Unresolved:

- The exact split of *"what the host provides"* vs *"what the component
  runtime provides"* at `host-embedding-boundary` is intentionally
  implementation-defined (CanonicalABI.md §Embedding). WasmCM's answer is
  in [03-host-abi.md](03-host-abi.md): the host provides the core-engine
  primitives; the runtime provides everything else.
- Whether `start` and `value` sections should be treated as v0.1 MVP: both
  are 🪙-gated in the current spec, so deferring them is safe.

---

## Inventory B — Canonical ABI operations

Notation for the `needs` column:

- **mem** — read / write linear memory
- **realloc** — calls `realloc` option
- **pr** — calls `post-return` option
- **call-l** — calls a lifted (component-level) function
- **call-c** — calls a lowered (core-level) function
- **rtable** — touches per-instance resource table (guest-side data
  structure — not core engine)

All rows source from `CanonicalABI.md`; specific sections are noted.

### B.1 Value-type lift / lower

| type-or-op | lift steps | lower steps | needs | defer? | source |
|---|---|---|---|---|---|
| bool | flat-lift `i32` → coerce to `{false, true}` | flat-lower `{0, 1}` → `i32` (store byte in memory form) | mem (store form only) | no | §Flat Lifting / §Flat Lowering / §Loading / §Storing |
| s8 / u8 / s16 / u16 / s32 / u32 | flat-lift `i32`; sign-extend / narrow per type | narrow / zero-or-sign extend into flat `i32` | mem (store form) | no | §Loading / §Storing / §Flattening |
| s64 / u64 | flat-lift `i64`; sign-extend / narrow | flat-lower into `i64` | mem (store form) | no | §Loading / §Storing |
| f32 / f64 | flat-lift `f32` / `f64`; canonicalize NaN if configured | flat-lower `f32` / `f64`; canonicalize NaN | mem (store form) | no | §Loading / §Storing (NaN canonicalization) |
| char | flat-lift `i32` → validate Unicode scalar value (trap on surrogate / > `0x10FFFF`) | validate → flat-lower `i32` | mem (store form) | no | §Loading / §Storing |
| string | read `(ptr, len)` pair; validate encoding (UTF-8 / UTF-16 / latin1+utf16); materialize | encode into `realloc`-ed buffer in dest memory per encoding option; write `(ptr, len)` | mem, realloc, pr (transitively via list-of-char inside aggregates) | no | §Loading / §Storing / §canon lift/lower (string-encoding opt) |
| list\<T\> | read `(ptr, len)`; loop-load `len` elements of T at aligned offsets | realloc buffer `len * size(T)` at alignment(T); loop-store each element | mem, realloc; pr transitively | no | §Loading / §Storing / §Alignment / §Element Size |
| list\<T, N\> (fixed) | loop-load exactly N elements of T inline | loop-store exactly N elements inline (no realloc for length) | mem; realloc only if T needs it | no | §Loading / §Storing |
| record | for each field in declaration order: load at running offset advanced by alignment(fᵢ) | for each field: store at running offset advanced by alignment(fᵢ) | mem; realloc / pr if any field needs it | no | §Loading / §Storing / §Alignment |
| tuple | despecializes to record with numeric names | same as record | same as record | no | §Despecialization |
| variant | load discriminant (smallest int fitting cases); load payload of selected case at max-alignment slot | store discriminant; store payload of chosen case; pad to max case size | mem; realloc / pr per payload | no | §Loading / §Storing / §Flattening (join) |
| option\<T\> | despecializes to variant `{none, some(T)}` | same as variant | same as variant | no | §Despecialization |
| result\<T, E\> | despecializes to variant `{ok(T)?, err(E)?}` | same as variant | same as variant | no | §Despecialization |
| flags | load N bits packed into ceil(N/8) bytes (or into `i32`s in flat form) | store bits packed | mem | no | §Loading / §Storing / §Flattening |
| enum | despecializes to variant of empty payload cases | same | mem | no | §Despecialization |
| own\<T\> | flat `i32` handle → lookup in *source* rtable; validate own; remove; insert into *dest* rtable → new `i32` | reverse: remove from source, insert into dest as own; on drop-in-transit invoke dtor | rtable; call-c (dtor on drop) | no | §Resource State / §Table State / canon resource.* |
| borrow\<T\> | flat `i32` → lookup source rtable; require live; insert borrow into dest rtable; bump `num_lends` on source own | reverse: on return / task-end decrement `num_lends`; trap if borrows outlive owner | rtable | no | §Resource State |
| stream\<T\> 🔀 | rendezvous-based buffer plumbing | ditto | mem, rtable, async | **yes (🔀)** | §Stream State / §canon stream.* |
| future\<T\> 🔀 | single-value async slot | ditto | mem, rtable, async | **yes (🔀)** | §Future State / §canon future.* |
| error-context 🔀 | opaque handle with debug string | ditto | rtable | **yes (🔀)** | §canon error-context.* |

### B.2 Canonical built-ins

| type-or-op | steps | needs | defer? | source |
|---|---|---|---|---|
| canon lift | (bind) capture core func + opts. (call) push task, apply backpressure if async, flat-lift params, invoke core, flat-lift results, run post-return | mem, realloc, pr, call-c | no (sync path only) | §canon lift |
| canon lower | (bind) capture component func + opts. (call) flat-lower args, call component func, flat-lower results | mem, realloc, call-l | no (sync path only) | §canon lower |
| canon resource.new | allocate `(rep, owning-instance)` slot in rtable; return `i32` handle | rtable | no | §canon resource.new |
| canon resource.drop | remove handle from rtable; if own and dtor present, invoke dtor with rep; trap if `num_lends > 0`; trap if handle is borrow-outstanding | rtable, call-c (dtor) | no | §canon resource.drop |
| canon resource.rep | look up handle; return stored `i32` / `i64` rep; trap on absent / type-mismatch | rtable | no | §canon resource.rep |
| canon context.get 🔀 | read i-th slot of task-local context array | (async runtime state) | **yes (🔀)** | §canon context.get |
| canon context.set 🔀 | write i-th slot of task-local context array | (async runtime state) | **yes (🔀)** | §canon context.set |
| canon backpressure.set 🔀 | set component-instance backpressure flag; gates new task admission | (async runtime state) | **yes (🔀)** | §canon backpressure.set |
| canon task.return 🔀 | lift results into caller; trap if borrows outstanding | mem, realloc, rtable | **yes (🔀)** | §canon task.return |
| canon task.cancel 🔀 | mark task cancelled; trap if borrows outstanding | rtable | **yes (🔀)** | §canon task.cancel |
| canon waitable-set.new / .wait / .poll / .drop 🔀 | allocate / block / poll / free waitable-set | rtable, async | **yes (🔀)** | §canon waitable-set.* |
| canon waitable.join 🔀 | add / remove a waitable from a set | rtable | **yes (🔀)** | §canon waitable.join |
| canon subtask.cancel / .drop 🔀 | request cancellation / free subtask handle | rtable, async | **yes (🔀)** | §canon subtask.* |
| canon stream.new / .read / .write / .cancel-* / .drop-* 🔀 | stream lifecycle and rendezvous | mem, realloc, rtable, async | **yes (🔀)** | §canon stream.* |
| canon future.new / .read / .write / .cancel-* / .drop-* 🔀 | future lifecycle and rendezvous | mem, realloc, rtable, async | **yes (🔀)** | §canon future.* |
| canon error-context.new / .debug-message / .drop 🔀 | allocate / read / free error-context | mem, realloc, rtable | **yes (🔀)** | §canon error-context.* |
| canon thread.index 🧵 | return thread's index in instance table | (thread runtime) | **yes (🧵)** | §canon thread.index |
| canon thread.new-indirect 🧵 | spawn explicit thread; await resumption | (thread runtime) | **yes (🧵)** | §canon thread.new-indirect |
| canon thread.resume-later / .suspend / .suspend-then-resume / .suspend-then-promote / .yield* 🧵 | scheduling primitives | (thread runtime) | **yes (🧵)** | §canon thread.* |
| canon thread.spawn-ref / .spawn-indirect / .available-parallelism 🧵② | shared-everything spawn + hw parallelism report (Preview 3+) | (thread runtime) | **yes (🧵②)** | §canon thread.spawn-* / §canon thread.available-parallelism |

### B.3 Helper primitives (not directly emitted but required)

| type-or-op | description | needs | defer? | source |
|---|---|---|---|---|
| despecialize | Reduce tuple → record, option/result → variant, enum → variant, before any lift/lower | — | no | §Despecialization |
| alignment(T) | Compute byte alignment of type T (used to advance offset in aggregates) | — | no | §Alignment |
| element-size(T) | Compute byte size of T for list/record layout | — | no | §Element Size |
| flatten(T) | Compute the flat `i32` / `i64` / `f32` / `f64` core-value sequence for T; join-of-variants uses max-cardinality rule | — | no | §Flattening |
| load(T, ptr) | Read T from linear memory at ptr; recurse on aggregates | mem | no | §Loading |
| store(T, ptr, v) | Write T to linear memory at ptr; recurse on aggregates | mem, realloc (for lists / strings only) | no | §Storing |
| flat-lift(T, core-values) | Convert incoming flat core values to a component value | mem (if flat count > MAX_FLAT_PARAMS/RESULTS spill) | no | §Flat Lifting |
| flat-lower(T, v) | Convert outgoing component value to flat core values | mem, realloc (spill) | no | §Flat Lowering |
| lifting-lowering-context | The `Options` + task + component-instance state carried through every lift / lower | — | no | §Lifting and Lowering Context / §Canonical ABI Options |
| MAX_FLAT_PARAMS / MAX_FLAT_RESULTS | Threshold at which parameters or results spill through a `realloc`-allocated buffer instead of flat core values | mem, realloc | no | §Flattening |
| resource-table state | Per-instance table mapping `i32` handle → `(rep, owning-instance, kind, num_lends)` | rtable | no | §Table State / §Resource State |

Unresolved:

- `CanonicalABI.md` now factors the full per-type lift/lower pseudo-code
  into the `canonical-abi/` subdirectory. When implementation begins, pull
  `design/mvp/canonical-abi/CanonicalABI.py` for the concrete reference
  algorithms; the top-level markdown only summarizes and defers to it.
- String encoding negotiation (`utf8` / `utf16` / `latin1+utf16`) is a
  bind-time constant per lifted / lowered function (per `canon` opt), not
  a per-call runtime decision. WasmCM can specialize adapters per encoding.
- `list<T, N>` fixed-length lists are a recent addition — confirm binary
  encoding when implementing.

---

## Summary counts

| Category | Total | Deferred (Preview 3+) | v0.1 in-scope |
|---|---:|---:|---:|
| Decoding (A.1) | 14 | 2 (🪙 start, value) | 12 |
| Validation (A.2) | 6 | 0 | 6 |
| Aliases + type identity (A.3) | 8 | 0 | 8 |
| Import / export matching (A.4) | 9 | 1 (🪙 value) | 8 |
| Core-engine touchpoints (A.5) | 4 | 0 | 4 |
| Canonical binding (A.6) | 5 | 0 | 5 |
| Component instantiation (A.7) | 3 | 0 | 3 |
| Runtime execution (A.8) | 6 | 1 (🪙 start) | 5 |
| Resource semantics (A.9) | 4 | 0 | 4 |
| Host boundary + deferred (A.10) | 5 | 4 (🔀🧵🧵② GC) | 1 |
| Value-type lift/lower (B.1) | 20 | 3 (🔀 stream / future / error-ctx) | 17 |
| Canonical built-ins (B.2) | ~30 | ~25 (🔀🧵🧵②) | 5 |
| Helper primitives (B.3) | 10 | 0 | 10 |
| **Total** | **~124** | **~36** | **~88** |

Roughly **~90 operations** are in-scope for WasmCM v0.1. Of those, only
**14** touch a core-engine primitive; the remaining **~76** are pure
metadata / plan / bookkeeping and are candidates to execute inside guest
WebAssembly.
