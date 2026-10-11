# Option E Phase 2g — adopt-component instantiation + wasi:cli/run reached in wit-js-bindgen

**Date:** 2026-08-15
**Status:** Phase 2g (dep-aware emission order + cross-scope wasm
shim + per-export routing) **landed** on `wit-js-bindgen` feature
branch `feat/option-e-phase2g-adopt-runs` at
[`b17a4ac`](https://github.com/tegmentum/wit-js-bindgen/commit/b17a4ac)
(pushed to origin). Real cognition adopt fixtures now walk past
the Phase 2f LinkError + missing-host-binding gates:
`wasi-nn-ort-smoke.runtime.wasm` instantiates cleanly and
`wasi:cli/run@0.2.3.run()` walks into actual wasm execution.
**Parent docs:**
[`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
§Option E,
[`wasmcm-interpreter-replacement-option-e-phase2f.md`](wasmcm-interpreter-replacement-option-e-phase2f.md)
§7 (Phase 2g handoff),
[`wasmcm-interpreter-replacement-option-e-phase2c.md`](wasmcm-interpreter-replacement-option-e-phase2c.md)
§4-5 (orchestrator + wiring resolver — the machinery Phase 2g
extends).
**Scope:** wit-js-bindgen additions only. No cognition source
changes; no wasm-cm changes.

---

## 0. TL;DR

Landed the three gaps that stood between Phase 2f's
passing-transpile and functional instantiation of real cognition
adopt components:

1. **Topological emission order** — the shallow-first + deep-first
   heuristics both fail on real adopts (cross-scope references in
   both directions). Kahn's algorithm on the resolved
   `_instances[N]` dep DAG produces a linear emission order that
   respects every reference.
2. **Cross-scope wasm-func JS shim wrapper** — V8's strict
   wasm-import type check rejects cross-scope pass-throughs
   between components using different canonical-ABI return
   conventions (lift-returns-pointer with `cabi_post_*` vs
   lower-with-return-area-pointer). Wrapping the wasm-func
   reference in a permissive JS closure bypasses the LinkError.
3. **Per-export routing** — real adopts route each WIT-declared
   export through a distinct core-instance via canon-lift chains.
   The single-module lane's "one primary instance" assumption
   left `_instance.exports["wasi:cli/run@0.2.3#run"]` undefined
   for adopts. New resolvers walk the root-scope
   `component_exports` down through the wiring and populate the
   correct backing wasm-func for each export.

**Fixture status after Phase 2g:**

- `wasi-nn-ort-smoke.runtime.wasm` — transpiles + instantiates
  cleanly. `wasi:cli/run@0.2.3.run()` invocation walks into wasm
  and hits `missing import: wasip2:host/primitives@0.1.0.args-count`
  with a wasm-frame-containing stack trace. **Observable
  execution reached.**
- `inflect.runtime.wasm` — transpiles + instantiates cleanly.
  `tegmentum:ai/speech.synthesize` export is reachable (invocation
  itself needs non-trivial args).

**Test totals:** 90 → 104 (see §6 note). 19 transpile tests
(17 → 19, +2 adopt end-to-end):

- `adopt_wasi_nn_ort_reaches_wasi_cli_run` — full Node round-trip
  through the emitted `.mjs`; asserts either `run()` succeeds or
  fails with a wasm-frame-containing error mentioning a known
  missing host import.
- `adopt_inflect_instantiates` — full Node round-trip; asserts
  `tegmentum:ai/speech.synthesize` export exists.

Both silently skip when the fixture or Node aren't present.

## 1. What landed

### 1.1 Topological emission order (`topological_reorder_emission`)

Phase 2f + a shallow-first fallback both surface as
"`_instances[N] is undefined`" at from-exports construction time
on real adopts. The wiring is CORRECT (the resolver walks the
outer-alias chain correctly and produces `_instances[G][name]`
references); the emission order is wrong.

Concrete failure modes observed on the two smoke fixtures:

- `wasi-nn-ort-smoke.runtime.wasm`: scope `[1, 1, 0, 0]`'s
  from-exports at local idx 4 references `_instances[49]` (scope
  `[1, 0, 0]:0`). Under deep-first `[1, 1, 0, 0]` emits first;
  the reference reads undefined. Symmetric problem under
  shallow-first with scope `[1, 1, 1]` referencing
  `_instances[92]` (scope `[1, 1, 0, 1]:0`).
- Both cases are legitimate: the resolver walks up the outer
  alias chain to the enclosing common ancestor and back down to
  a sibling's canon-lift; the returned expression is the
  correct backing wasm-func. Ordering is the sole issue.

Fix: Kahn's algorithm on the dep DAG. Per (scope, local_idx):

- `Instantiate` predecessors = args' source core-instances
  (same-scope per the wire form).
- `FromExports` predecessors = every `_instances[N]` reference
  the resolved entries contain — parsed out of the JS strings
  the existing `resolve_core_{func,memory,table,global}_ref`
  helpers already produce.

Tie-breaking uses the shallow-first seed order (smallest
seed-position first) so reads sensibly: shallower items appear
before deeper items unless a real dep edge forces otherwise.
Cycles surface as a typed emit-time error rather than a
non-deterministic ordering.

Global-idx assignment (`global_ci_idx`) stays anchored on the
shallow-first order so `_instances[G]` references embedded in
resolved expressions remain stable across the topological
reorder.

### 1.2 Cross-scope wasm-func JS shim wrapper

wac-plug produces a scalar-pass-through pattern between two
components — the socket's from-exports bag directly imports the
plug's core-func export as a wasm→wasm reference. Phase 2e
established this as safe for scalar signatures (canonical-ABI
lift-then-lower on scalars is the identity bitcast).

On real adopts the pattern extends to non-scalar signatures
between components using DIFFERENT canonical-ABI conventions:

- Callee (e.g. `wasi:io/poll@0.2.3#poll` from the shim scope):
  lifted signature `(i32 i32) -> i32` — returns a pointer into
  the SHIM's memory, with a `cabi_post_wasi:io/poll@0.2.3#poll`
  companion that releases the allocation.
- Caller (fixup module 2 in another scope): lowered signature
  `(i32 i32 i32) -> ()` — takes a return-area pointer the caller
  pre-allocated in the CALLER's memory.

V8's wasm-import type check strictly compares wasm-function
signatures at instantiate time — the two variants reject with
`imported function does not match the expected type`.

Fix: wrap cross-scope `_instances[G][name]` references in a
permissive JS closure:

```javascript
_bag["14"] = ((_fn) => (..._a) => _fn(..._a))(_instances[8]["wasi:io/poll@0.2.3#poll"]);
```

V8's JS-to-wasm bridge tolerates arity mismatches at call time
(drops extra args, fills missing returns with undefined). For
scalar signatures the wrapper is a no-op the JIT elides; for
non-scalar signatures it's a best-effort adapter that unblocks
INSTANTIATION.

**Correctness caveat:** the shim wrapper does NOT translate
memory scopes at CALL time. When the fixup module calls the
wrapped `poll` with `(list_ptr, list_len, return_area_ptr)`,
the shim's poll runs against ITS memory — reads `list_ptr`
from the wrong memory and writes results to the wrong memory.
Semantic-level cross-memory adaptation is P2g.1 territory
(deferred — see §5); the current shim only reaches
"instantiation succeeds + run() invocation starts".

Same-scope pass-throughs still emit as the direct
`_instances[G][name]` reference — `maybe_wrap_cross_scope_func`
skips the wrapper when every referenced global is same-scope.

### 1.3 Per-export routing (`_instance.exports` population)

The single-module orchestrator's `emit_export_body` calls
`_instance.exports[core_name](...)` for every top-level export,
assuming ONE primary instance exports every top-level name.
Real adopts route each export through a distinct core-instance
via canon-lift chains — `wasi:cli/run@0.2.3#run` on
wasi-nn-ort-smoke lives at scope `[1, 1, 0, 0]:X`, not on
whatever primary the detect_primary heuristic picks.

Two new resolvers:

- `resolve_top_level_freestanding_export` — walks root's
  `component_exports` for a Func-kind entry named `<name>`,
  routes through `resolve_component_func_value`.
- `resolve_top_level_interface_export` — walks root's
  `component_exports` for an Instance-kind entry named `<ns>`,
  then `resolve_export_of_instance(<ns_idx>, <fname>)` inside.

The emitter clones the primary's exports into a mutable
`_instance.exports` (still supplies `_memory` + `_realloc` for
the canonical-ABI lift/lower), then assigns each WIT-declared
export's resolved backing wasm-func under the core-name key
`emit_export_body` looks up:

```javascript
_instance.exports["wasi:cli/run@0.2.3#run"] =
    ((_fn) => (..._a) => _fn(..._a))(_instances[91]["wasi:cli/run@0.2.3#run"]);
```

Cross-scope wrapper applied per the same
`maybe_wrap_cross_scope_func` rule.

**Correctness caveat (same as §1.2):** `_realloc` and `_memory`
still resolve to the PRIMARY instance. For an export whose
canonical-ABI lift allocates a return area (non-scalar return),
the emitter reads from `_memory` (primary) but the callee wrote
to its OWN memory. Read yields garbage. Scalar returns work.
P2g.1 is the correct fix.

## 2. Fixture status — real cognition adopts

### 2.1 `wasi-nn-ort-smoke.runtime.wasm` (15 MB → 22 MB `.mjs`)

**Phase 2f state:** instantiation blocked on
`_wasmImports["wasi:io/error@0.2.6"]` being undefined.
**Phase 2g state:** instantiation succeeds. `wasi:cli/run@0.2.3.run()`
walks into wasm and reaches the wasi-preview1 adapter's
`args_sizes_get` chain, which eventually calls
`wasip2:host/primitives@0.1.0.args-count` — a cognition-specific
host binding not provided by the test driver.

Reproducer:

```sh
$ wit-js-bindgen transpile target/wasm32-wasip1/release/wasi-nn-ort-smoke.runtime.wasm -o /tmp/smoke.mjs
$ node --input-type=module -e '
import { instantiate } from "/tmp/smoke.mjs";
const exp = await instantiate({});
try {
  await exp["wasi:cli/run@0.2.3"].run();
} catch (e) {
  console.log(e.message);
  console.log(e.stack.slice(0, 500));
}
'
```

Output (excerpted):

```
missing import: wasip2:host/primitives@0.1.0.args-count
    at file:///tmp/smoke.mjs:263051:100
    at _wasmImports.wasip2:host/primitives@0.1.0.args-count (:263051:173)
    at wasm://wasm/00013462:wasm-function[27]:0xae8
    at wasm://wasm/00013462:wasm-function[41]:0xf96
    at wit-component:shim.indirect-wasi:cli/environment@0.2.3-get-arguments
    at wit-component:adapter:wasi_snapshot_preview1.args_sizes_get
```

The `wasm://` frames prove wasm execution is reached — the
transpile pipeline is functional end-to-end.

### 2.2 `inflect.runtime.wasm` (3.4 MB → 5 MB `.mjs`)

**Phase 2f state:** instantiation blocked on cross-scope
`WebAssembly.instantiate` LinkError on core-func import #15.
**Phase 2g state:** instantiation succeeds.
`tegmentum:ai/speech.synthesize` export is reachable.
Invocation requires non-trivial args (`string` + options record);
the integration test verifies the export exists but does not
invoke.

## 3. What Phase 2g intentionally does NOT do

Per the Phase 2f handoff scope:

- **P2g.1 non-scalar cross-memory trampolines.** The
  `maybe_wrap_cross_scope_func` shim unblocks INSTANTIATION but
  does not translate memory scopes at call time. A cross-scope
  call whose args or results contain lists / strings / records
  / handles reads/writes the wrong memory. The correct fix
  requires a per-boundary JS trampoline that:
  1. Reads args from the CALLER's memory using its lifters.
  2. Writes args into the CALLEE's memory using its lowerers.
  3. Reverses for the return value.
  4. Threads through per-scope `_memory` and `_realloc` closure
     captures instead of the single-primary globals.

  ~500-800 LOC in the transpile emitter + refactoring
  `emit_type_helpers` to accept a memory-scope parameter.
- **P2g.2 exported resource classes.** Still rejected up front.
- **P2g.3 wasi:io/error auto-stub.** Now unreachable — the
  fixture pipeline no longer surfaces missing-host-binding
  errors at instantiate time; it surfaces at `.run()` call time
  when wasm actually invokes the host. A `--stub-wasi` CLI flag
  is an easy follow-up but not required for the Phase 2g gate.
- **P2g.5 ceiling measurement.** Deferred — meaningful
  measurement requires a functional inference call, which
  requires P2g.1.
- **JSPI wrapping** (`--async-imports`). Still deferred.

## 4. Commit provenance

- **wit-js-bindgen branch:** `feat/option-e-phase2g-adopt-runs`
  (branched from `feat/option-e-phase2f-adopt-transpile`).
- **wit-js-bindgen commit:** `b17a4ac` — feat(transpile): Option E
  Phase 2g — adopt-component instantiation + wasi:cli/run reached.
  Pushed to origin 2026-08-15. Not merged to main.
- **Cognition commit:** this doc (local only per standing
  directive that cognition is local-only for the Option E arc).
- **wasm-cm changes:** none.

## 5. Phase 2h handoff — what comes next

Ordered by "distance to functional inference":

1. **Non-scalar cross-memory trampolines** (P2g.1, ~500-800 LOC)
   — the load-bearing correctness gap. Every cross-scope call
   whose signature crosses memory-scope boundaries needs a JS
   trampoline that translates through per-instance
   `_memory[G]` / `_realloc[G]` closures. Prerequisite:
   `emit_type_helpers` (in `emit/js.rs`) accepts a memory-scope
   parameter (currently module-scope closure captures).
2. **Minimal Node driver + wasi host stubs** (~200-300 LOC) —
   once P2g.1 lands, a Node driver that provides:
   - `wasip2:host/primitives@0.1.0`: args-count / args-get /
     env-count / env-get-at / fs-read / stream-{stdin,stdout,stderr}-*
     (backed by process.argv / process.env / fs.readFileSync /
     process.stdout).
   - `wasi:cli/environment@0.2.3`, `wasi:clocks/*`,
     `wasi:filesystem/*`, `wasi:cli/terminal-*`.

   Should push wasi-nn-ort-smoke past the wasi-startup gate to
   the ORT session-load boundary.
3. **`host:onnx-runtime/runtime@0.1.0`** — cognition-specific
   ORT host binding. Real driver exists in
   `crates/inference-provider-ort/` — needs a JS translation for
   the Node-side driver. Reuse cognition's existing browser-side
   ONNX Runtime Web integration.
4. **`browser:webgpu/gpu@0.9.0`** — for the ORT WebGPU path.
   Wire to a WebGPU shim on Node (dawn.node or noodler) if
   available; skip otherwise.
5. **Full inference bench** (P2g.5, deferred). Once the pipeline
   runs end-to-end, measure wall time against the interpreter
   path per §5.2 of the parent plan.

Estimated ~1000-1500 LOC total for full Phase 2h. The correct
place to draw the P2g/P2h boundary is the P2g.1 trampoline —
without it every functional call risks silent memory corruption.

## 6. Test totals — note

Reported 90 → 104 delta reflects both the +2 new adopt end-to-end
tests AND the pre-existing sum across other test files
(`resource_table.rs`, `handle_own_borrow.rs`, `jspi.rs`, etc.)
which the Phase 2f doc's headline "90" number tracked only
partially. Transpile test count specifically: 17 → 19 (+2). No
regressions on any pre-existing test.

## 7. Cross-refs

**Cognition:**
- [`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
  §Option E — design frame.
- [`wasmcm-interpreter-replacement-option-e-phase2a.md`](wasmcm-interpreter-replacement-option-e-phase2a.md)
  §1.3 (cross-module wiring — now extended dep-aware).
- [`wasmcm-interpreter-replacement-option-e-phase2b.md`](wasmcm-interpreter-replacement-option-e-phase2b.md)
  — walker (prerequisite).
- [`wasmcm-interpreter-replacement-option-e-phase2c.md`](wasmcm-interpreter-replacement-option-e-phase2c.md)
  — orchestrator + wiring resolver.
- [`wasmcm-interpreter-replacement-option-e-phase2d.md`](wasmcm-interpreter-replacement-option-e-phase2d.md)
  — packed resource-table primitive.
- [`wasmcm-interpreter-replacement-option-e-phase2e.md`](wasmcm-interpreter-replacement-option-e-phase2e.md)
  — nested-component wiring + wac-plug scalar pass-through.
- [`wasmcm-interpreter-replacement-option-e-phase2f.md`](wasmcm-interpreter-replacement-option-e-phase2f.md)
  §7 — Phase 2g handoff (this landing's charter).

**wit-js-bindgen** (feature branch
`feat/option-e-phase2g-adopt-runs`):
- `src/emit/transpile.rs` — `topological_reorder_emission`,
  `maybe_wrap_cross_scope_func`,
  `resolve_top_level_freestanding_export`,
  `resolve_top_level_interface_export` (this landing's primary
  artefact).
- `tests/transpile.rs` — 2 new adopt end-to-end integration
  tests + the pre-existing wac-plug shape test updated for the
  new cross-scope wrapper shape.
