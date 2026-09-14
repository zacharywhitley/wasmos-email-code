# 02 — Operation Classification

Every operation from [01-operation-inventory.md](01-operation-inventory.md)
is assigned to exactly one of four buckets. This is the concrete test of
the WasmCM thesis: if a substantial majority land in the guest, and the
host bucket collapses to a small primitive set, the architecture works.

## Buckets

| Bucket | Definition |
|---|---|
| **guest-only** | Runs entirely inside WasmCM guest Wasm. No host call needed. |
| **host-only** | Runs on the host side; the guest cannot do it because it requires control of the core-Wasm engine. |
| **guest-orchestrated / host-primitive** | The guest plans and drives the operation; the host provides a narrow primitive that the guest calls one or more times. This is the dominant pattern for anything that reaches into the core engine. |
| **unresolved** | Requires further investigation before implementation. |

## Bucket rules

1. **Metadata is always guest.** Parsing, validation, type identity, alias
   resolution, import matching, canon binding, resource-table bookkeeping,
   plan construction, generativity — none of these touch the core engine.
2. **Engine actions are host-primitive.** `compile`, `instantiate`, `call`,
   linear-memory read/write, table read/write, global read/write — the
   engine owns these, but the guest decides *what* to do and *when*.
3. **CM semantics are never host.** The host does not know what a component
   is, what a resource is, or what a canonical adapter is. If a primitive
   would require the host to understand CM types, ownership, or lift/lower
   rules, it is the wrong primitive.
4. **Async is out of scope for v0.1.** All Preview-3 operations (🔀, 🧵,
   🧵②) are classified but marked as deferred; their bucket is provisional.

## Classification

### Guest-only (~76 operations)

All of A.1 decoding (except that decoded bytes for core modules become
input to `compile`), A.2 validation, A.3 aliases + type identity, A.4
import/export matching, A.6 canonical binding, A.7 component
instantiation (metadata plumbing), A.9 resource semantics, and all of B.3
helper primitives fall here.

Highlights:

- Component / core / nested-component / canon binary decoding.
- Structural type equality (after despecialization) and resource
  generativity tracking.
- Alias resolution (outer / export / core-export).
- Import matching by kind (function / value / type / instance / component
  / module) with subtyping rules.
- Type substitution for `with`-clauses at instantiation.
- Canon lift / lower / resource.new / resource.drop / resource.rep
  **binding** (as opposed to invocation): pure metadata capture of
  memory / realloc / post-return / string-encoding options.
- Resource-table allocation, transfer, and borrow-scoping (`num_lends`).
- Canonical ABI layout computation: `despecialize`, `alignment(T)`,
  `element-size(T)`, `flatten(T)`, `MAX_FLAT_PARAMS/RESULTS`.
- Canonical ABI value marshalling logic (the *decision* about which bytes
  to read / write; the actual read / write is a host primitive).

Rationale: none of these needs to know anything about the underlying
core-Wasm engine. They operate on IR, tables, and rules. The guest can
compile them, execute them deterministically, and cache their results.

### Host-only (0 operations)

**There are no pure host-only operations.** Every core-engine action is
initiated by the guest with a specific plan; the host never spontaneously
performs work the guest didn't ask for. The one apparent exception —
`invoke-resource-dtor` — is guest-driven: the guest, running its resource
table, decides that an owned handle is being dropped and instructs the
host to `call(dtor-func, [rep])`.

This is a strong signal that the thesis holds. If the host bucket were
non-empty, we would have found a semantic responsibility the guest could
not shoulder.

### Guest-orchestrated / host-primitive (14 operations)

These need a host call. In each row the *decision* stays with the guest;
the host provides only the narrow primitive named in the "primitive"
column. All primitive names are drafted in
[wit/core-engine.wit](../../wit/core-engine.wit).

| operation | primitive(s) | notes |
|---|---|---|
| compile-core-module (A.5) | `core-engine.compile` | Input: core-module bytes extracted by the guest decoder. Output: `module` handle. |
| instantiate-core-module (A.5) | `core-engine.instantiate` | Input: `module` + list of `extern-import` bindings the guest assembled from prior instances, aliases, and canon-lowered funcs. Output: `instance` handle. |
| invoke-component-start (A.8, 🪙) | `core-engine.call` | Guest lifts args, calls, lifts results. Deferred behind 🪙. |
| call-lifted-export (A.8) | `core-engine.call` (+ `memory-read` / `memory-write` for aggregates + `call` for `realloc` / `post-return`) | The guest is the "host" of the component from the CM POV. Argument marshalling is guest-decided; per-value reads / writes are primitive calls. |
| call-lowered-import (A.8) | `core-engine.call` (+ same) | Symmetric to the above; the guest supplies the import as a lambda via callback dispatch. |
| invoke-realloc (A.8) | `core-engine.call` on a `func` handle to the exported `realloc` | Selected at bind time from the canon opts; called from the guest when materializing outbound buffers. |
| invoke-post-return (A.8) | `core-engine.call` on a `func` handle to the exported `post-return` | Called after a lift returns; the guest decides when. |
| invoke-resource-dtor (A.8) | `core-engine.call` on a `func` handle to the resource's `dtor` | Guest resource-table decides drop timing; host executes the call. |
| B.1 mem-touching lift / lower rows | `core-engine.memory-read`, `memory-write` | The guest computes the offset via `alignment(T)` / `element-size(T)` and issues typed reads / writes. Adapter should also expose typed helpers for hot paths (see 03 §Rejected alternatives). |
| B.1 string / list flat-lowering | above + `core-engine.call` for `realloc` | The guest chooses encoding and size; primitives execute. |
| B.2 canon lift / lower runtime path | above, composed | The **bind** step is guest-only; the **call** step composes primitives. |
| A.5 assemble-core-imports | `core-engine.instantiate` (via `imports` param) | Assembly is guest-only; delivering the assembled imports is one primitive call. |
| host-embedding-boundary (A.10) | `core-engine.call` (+ `memory-*` when calling into the outer component) | This is where the "outside world" enters WasmCM. Modelled as: the outermost WasmCM entry point receives a component reference and a lifted-args payload; internally it collapses to normal call-lifted-export. |
| instantiate-nested-component (A.7, mixed) | Recursively any of the above | Not a new primitive; a composition of `compile` / `instantiate` / `call` calls driven by the same guest planner. |

### Unresolved (0 operations)

No CM operation is unresolved on the semantics side. Two implementation-
level unresolveds are documented for later phases, not blockers:

- Whether `list<T, N>` fixed-length lists have a stable binary encoding at
  implementation time (Binary.md is being amended). Track and follow spec.
- Whether canonical ABI hot paths should be generated as core-Wasm adapter
  modules (Stage B of §10 in the plan) or interpreted through the primitive
  API. Both are possible; the choice is a performance concern, not a
  correctness one, and is deferred to Milestone 10.

### Deferred (Preview 3+; ~36 operations)

Marked in the inventory with 🔀 / 🧵 / 🧵② / GC. When those features
arrive in v1.x they may require new host primitives — most likely a
future / stream buffer primitive that shares memory across component
boundaries — but this cannot inflate the current v0.1 host ABI.

## Summary

| Bucket | Count | Share of v0.1 |
|---:|---:|---:|
| guest-only | ~76 | ~86% |
| guest-orchestrated / host-primitive | 14 | ~14% |
| host-only | 0 | 0% |
| unresolved (semantic) | 0 | 0% |
| deferred (Preview 3+) | ~36 | (excluded from v0.1) |

The distribution supports the thesis: the Component Model can be
implemented in guest Wasm with the host reduced to a small primitive
substrate. **See [06-feasibility-verdict.md](06-feasibility-verdict.md)
for the conclusion this classification supports.**
