# Option E Phase 2ℓ.10 — per-scope host-import wrappers landed; V5 REFUTED as sole trap origin; new attribution vector V6 for Phase 2ℓ.11

**Date:** 2026-08-18.
**Status:** wit-js-bindgen code landed + merged to `main` + pushed
(commit `d9a77b2`). Cognition transpile regenerated with the new
wit-js-bindgen pin. **V5 CLOSED in-vitro** — end-to-end guest-side
tracing confirms the scoped wrappers write the correct string bytes
into the shim's own memory and the shim's `get_directories` returns
a byte-correct `Vec<(Descriptor, "/models")>`. **Bench still traps
at the same wall address** — V5 is necessary but not sufficient. A
new attribution vector V6 (post-`get-type` return dispatch) is
identified below with a load-bearing hypothesis for Phase 2ℓ.11.
**A/B measurement:** still UNVALIDATED (guest panics before completing
inference; trap position moved 2 breadcrumbs downstream — from
`descriptor.get-type return` to `AFTER descriptor.get-type
trampoline done`).
**CEILING VERDICT:** Phase 2j's 60× interpreter-vs-direct-ORT ceiling
remains UNVALIDATED end-to-end in cognition's ORT adopt lane.
**OPTION E DEPLOYMENT STATUS:** NOT deployed in cognition ORT adopt
lane. Phase 2ℓ.10's V5 fix landed and is confirmed correct — but the
next-downstream trap now dominates.
**Parent:** [Phase 2ℓ.9 landing](./wasmcm-interpreter-replacement-option-e-phase2l9-landing.md).
**Grandparent:** [Phase 2ℓ.8 breadcrumb diagnosis](./wasmcm-interpreter-replacement-option-e-phase2l8-breadcrumb-diagnosis.md).

---

## 0. TL;DR

1. Phase 2ℓ.10 landed **per-scope host-import wrappers** in
   wit-js-bindgen (`feat/option-e-phase2l10-per-scope-wrappers` →
   merged to `main` as `d9a77b2`, pushed). Every `_wasmImports[<ns>]
   [<name>]` reference that lands in a non-root `_bag` install site
   is now replaced by an inline scope-bound closure whose body reads
   `_scopeMem["<scope-key>"]` / `_scopeRealloc["<scope-key>"]` instead
   of the module-scope `_memory` / `_realloc` bindings. Root-scope
   wrappers unchanged; snapshot output byte-identical for every
   non-composed fixture.
2. **Design choice: approach (b) — scope-parameterized closures at
   install site**, not approach (a) — per-(scope,name) wrapper
   generation. Rationale: the wac-plug'd ORT hostboundary composition
   has ~5 wac scopes × ~30 host imports; approach (a) would emit
   ~150 near-duplicate wrappers, approach (b) emits 1 wrapper
   definition + N scope-bound install-site closures (N = 26 for this
   adopt). Wrapper contract stays uniform, JSPI Suspending wrap
   composes correctly at install time (see §2.3).
3. **Direct falsifier for V5 applied:** added a Node-level tracer
   around `_bag["5"] = (...args) => {…}` for the wasi-p2-filesystem-cm
   shim's `fs-preopen-name` install site. Confirmed the wrapper
   receives `args=[0, 1048496]`, calls the host impl → gets
   `"/models"` (7 bytes) back, then `_lower_prim_string(_scopeMem
   ["c1_0_4"], _scopeRealloc["c1_0_4"], 1048496, "/models")` writes
   `(ptr=1114144, len=7)` into c1_0_4 memory at offset 1048496 AND
   places the 7 bytes `/models` at 1114144. Read-back at ptr=1114144
   in `_scopeMem["c1_0_4"].buffer` yields the exact string
   `"/models"`. **V5 is closed.**
4. **Chain reaches further, then re-traps.** Adding tracers to the
   downstream trampolines (`c1_1_1 -> c1_0_4 :: get-directories` and
   `[method]descriptor.get-type`) shows:
   * `get-directories` runs to completion — returns
     `_dstRetPtr=1050992`, list `_p=1114184 _l=1` with element
     `(handle=1, string-ptr=1114144, string-len=7)`. Writes correct
     (dp, l) pair to the p1 adapter's return-area at `_a0=1119568`
     in `_scopeMem["c1_1_1"]`.
   * `[method]descriptor.get-type` runs — shim returns
     `Ok(DescriptorType::Directory)` = bytes `(0, 3)` at
     `_dstRetPtr=1050888` in c1_0_4. The 2-byte memcpy copies them
     byte-correct to `_a1=1119598` in c1_1_1.
   * **Trap fires AFTER get-type's trampoline completes** — same
     wall address, same 10-frame Rust panic chain. Every iter
     still throws `unreachable` with `outcome=threw`.
5. Bench replay (§3.1): 5-iter, load-avg 1m ≈ 2.70 (much
   lower than P2ℓ.9's 35.08), byte-identical `outcome=threw
   outcome_detail="unreachable" argmax=-1` per iter. Phase 2ℓ.10's
   fix moved the trap position ~2 breadcrumbs downstream but did
   not clear the panic. Deferred as Phase 2ℓ.11.

---

## 1. What landed in wit-js-bindgen

Single commit on `main`, pushed to origin:

### `d9a77b2` — `feat(transpile): Option E Phase 2ℓ.10 — per-scope host-import wrappers`

**Design (approach b, refined):**

* `emit_import_body_mem` — memory-parameterised companion to the
  existing `emit_import_body`. Same contract; adds `(mem_expr,
  rlc_expr)` params. Root callers continue to pass `"_memory"` /
  `"_realloc"` so their output is byte-identical to pre-P2ℓ.10.
* `emit_import_result_mem`, `emit_scoped_ctor_body`,
  `emit_scoped_method_body` — new memory-parameterised siblings
  that emit constructor / method / static wrapper bodies WITHOUT
  the outer `_wasmImports[…] = …;` wrapping (the caller controls
  where the wrapper lands, e.g. `_bag[…] = new WebAssembly.
  Suspending(…)`).
* `emit_scoped_bag_wrapper`, `resolve_import_ref`,
  `parse_wasm_imports_ref` — new pattern-parser + look-up helpers
  on the transpile side. Detect `_wasmImports["<ns>"]["<name>"]`
  shapes, resolve to freestanding func / resource ctor / method
  / static / drop, and emit the correct scope-bound closure
  (including `WebAssembly.Suspending` re-wrap for JSPI resource
  methods).
* Interception point: `emit_one_core_instance`'s `FromExports` arm.
  For each entry whose resolved value expression matches the
  `_wasmImports[…][…]` pattern AND whose bag lives in a non-root
  scope, the historic `_bag[<slot>] = _wasmImports[<ns>][<name>];`
  is replaced with an inline scope-bound wrapper. Resource-drop
  entries stay as raw references (no memory crossing → no wrap
  needed).

**Test coverage:**

* 48 transpile tests (was 47; added
  `shape_option_e_phase2l10_nested_bag_uses_scope_bound_wrapper`
  on the cognition `wasi-nn-ort-smoke.adopt.hostboundary.wasm`
  fixture) — all green.
* 58 snapshot tests all green (root-scope emission byte-identical).
* 5 jspi tests + 15 unit + 10 walker + 4 resource-table — all
  green.
* Regression sentinel: the new test asserts (a) the shim scope's
  `_bag["5"] = (...args) => {…}` scope-bound closure shape, (b)
  presence of `_scopeMem["c1_0_4"]` inside a bag wrapper, (c) the
  pre-P2ℓ.10 raw `_bag["5"] = _wasmImports[…]` shape MUST NOT
  reappear for that install site.

## 2. Design choice rationale + gotcha catalog

### 2.1 Approach (a) vs (b) — why (b) won

| Dimension | Approach (a) — per-scope wrappers | Approach (b) — scope-bound closures at install site |
| --- | --- | --- |
| Wrapper defs per composed adopt | ~150 (5 scopes × 30 imports) | ~25 (defs) + 27 (install closures) |
| JSPI Suspending composition | Trivial — per-scope emit chooses wrap | Composes at install time — `new WebAssembly.Suspending(async (...args) => await _wasmImports[…](…scope-bound-args))` |
| Root-scope byte identity | Trivial (root wrappers unchanged) | Trivial (root passes `"_memory"` / `"_realloc"` to same emit path) |
| Emission code churn | Higher — new "loop over scopes" surface | Lower — one shim call at each install site |
| Debuggability | Confusing — 5 wrappers per name | Cleaner — one wrapper + one install-site closure |

Approach (b) chosen.

### 2.2 Root-scope byte identity — where it matters

For any simple (non-wac-plug'd) fixture, `_wasmImports` gets passed
DIRECTLY to `WebAssembly.instantiate(module, _wasmImports)` (per
`emit_instantiate` in `src/emit/js.rs`). The wrapper body uses
`_memory` / `_realloc` module-scope bindings that get reassigned
AFTER instantiate; JS closure semantics capture by reference so
they see the post-instantiate value at call time.

Phase 2ℓ.10 preserves this exactly by having `emit_import_body`
delegate to `emit_import_body_mem` with `mem_expr = "_memory"` and
`rlc_expr = "_realloc"`. When those args match the historic
literals, the emit path also uses `lift_flat_expr` (not
`lift_flat_expr_mem`) to preserve byte identity of the flags-slots
count for multi-word flags. Snapshot tests confirm 0 diff.

### 2.3 JSPI Suspending composition

Pre-P2ℓ.10, JSPI-wrapped imports were `new WebAssembly.Suspending(
async (...args) => {…})` at the wrapper definition. That definition
was then installed byte-for-byte into every consumer's bag.

Post-P2ℓ.10, the wrapper definition is UNCHANGED at root — the
Suspending wrap is preserved. For non-root bag installs, the
scope-bound closure re-wraps in `new WebAssembly.Suspending(async
(...args) => {…})` at the install site so the JSPI semantic
survives the scope bridge. This is critical for the ORT session's
`[method]session.run` — which suspends across `onnxruntime-node`'s
Promise-returning `session.run(feeds)`.

Verification: emitted output line 8890-8905 for the c1_1_0 (smoke
consumer) scope shows the correct shape:

```js
_bag["0"] = new WebAssembly.Suspending(async (...args) => {
    const _cls = ((imports["host:onnx-runtime/runtime@0.1.0"] ?? {}).Session);
    if (!_cls) throw new Error(...);
    const _r = (await _cls.load(_readList(_scopeMem["c1_1_0"], args[0], args[1], …)));
    _lower_anon13(_scopeMem["c1_1_0"], _scopeRealloc["c1_1_0"], args[2], _r);
});
```

## 3. Bench result after the fix

### 3.1 Load-stamped 5-run

```
$ uptime
 8:07 up 10 days, 23:03, ..., load averages: 2.70 3.51 6.22

$ for i in 1 2 3 4 5; do node web/test/bench-runtime-wasi-nn-ort-hostboundary.mjs; done
[iter 1] promisingFn threw: unreachable
[iter 1] RUN: inference_ms=NaN wall_ms=127.9 compile_ms=5.6 \
    instantiate_ms=3.9 prewarm_ms=104.6 promising_reachable=true \
    argmax=-1 argmax_value=NaN samples=0 outcome=threw \
    path=hostboundary outcome_detail="unreachable"
[iter 1] CORR: argmax=-1 argmax_expected=470 pass=false
[iter 2] RUN: inference_ms=NaN wall_ms=58.3 …outcome=threw
[iter 3] RUN: inference_ms=NaN wall_ms=58.3 …outcome=threw
[iter 4] RUN: inference_ms=NaN wall_ms=57.9 …outcome=threw
[iter 5] RUN: inference_ms=NaN wall_ms=57.9 …outcome=threw
```

Wall-time: 127.9ms (iter 1, V8 warmup) → 57.9/58.3ms steady-state.
Load-avg was **2.70** (compare P2ℓ.9 §3.2 at 35.08 — this session
had a much quieter box). Wall-time is proportionally smaller,
confirming that P2ℓ.9's high-load figures were pure environmental
noise. **The trap position is byte-identical to Phase 2ℓ.9 §3.1
and Phase 2ℓ.7 §3** — same 10-frame Rust panic chain, same last
frame `rust_begin_unwind`.

Full trap trace (verbatim from P2ℓ.9 §3.1; the wasm function
indices are unchanged because the transpile-time bag rewrite does
NOT touch the smoke wasm's function table):

```
< trap: RuntimeError: unreachable >
    at wasi_nn_ort_mobilenet_smoke.wasm.abort           (fn 221)
    at std::sys::pal::wasi::abort_internal              (fn 126)
    at std::process::abort                              (fn  95)
    at ___rust_abort                                    (fn 103)
    at ___rust_start_panic                              (fn  65)
    at rust_panic                                       (fn 100)
    at std::panicking::panic_with_hook                  (fn  88)
    at panic_handler                                    (fn  85)
    at ___rust_end_short_backtrace::panic_handler0      (fn  84)
    at rust_begin_unwind                                (fn 106)
```

### 3.2 Where the chain reaches (in-vitro tracer)

To characterize what Phase 2ℓ.10 actually closed, I instrumented
the transpile output with `process.stderr.write` breadcrumbs at
three trampoline sites (removed from the checked-in artifact) and
one host-side tracer at `fs-preopen-name`. The captured sequence:

```
[BENCH] === START instantiate ===
[BENCH] === END instantiate (3.8ms) ===
[BENCH] === START promisingFn ===
[TRACE c1_1_1 get-directories] entered, _a0=1119568
[HOST] fs-preopen-count() = 1
[TRACE _bag[5] c1_0_4 fs-preopen-name] args=[0, 1048496] …
[HOST] fs-preopen-name(0) = "/models"
[TRACE _bag[5]] got _r="/models"; writing to args[1]=1048496
[TRACE _bag[5]] wrote (ptr=1114144, len=7); string bytes at ptr = "/models"
[TRACE c1_1_1 get-directories] after _target: _dstRetPtr=1050992
[TRACE c1_1_1 get-directories] _p=1114184 _l=1
[TRACE c1_1_1 get-directories] elem 0: _hIn=1 _sPtr=1114144 _sLen=7
[TRACE c1_1_1 get-directories] wrote result to _a0=1119568 in srcMem(c1_1_1)
[TRACE c1_1_1 get-directories] calling _cabiPost=true
[TRACE c1_1_1 get-directories] done
[TRACE c1_1_1 get-type] entered, _a0=1 _a1=1119598
[TRACE c1_1_1 get-type] _dstH0=1, calling _target
[TRACE c1_1_1 get-type] _dstRetPtr=1050888, bytes at ptr in dstMem: 0,3
[TRACE c1_1_1 get-type] after copy, bytes at _a1 in srcMem: 0,3
[TRACE c1_1_1 get-type] done
< trap >
```

Every trampoline completes normally. `get-directories` returns a
byte-correct `Vec<(Descriptor{handle=1}, "/models")>` into the p1
adapter's return area. `[method]descriptor.get-type` on handle=1
returns `Ok(DescriptorType::Directory)` = bytes `(0, 3)` at the
p1 adapter's return-area — byte-correct (Result outer disc=0,
inner enum tag=3 = `directory` per the WASI 0.2.3 filesystem/types
enum ordering).

**The trap fires between `[TRACE c1_1_1 get-type] done` and any
subsequent observable.** No further trampoline logs, no further
host primitive calls. The chain has advanced two breadcrumbs
downstream of P2ℓ.8's characterization — but a new impassable
frontier has appeared.

### 3.3 Which wac scope is on the load-bearing path

The composition has TWO p1 adapters — one in scope c1_1_0 (the
first pipe stage) and one in scope c1_1_1 (the smoke wasm's own).
Both scopes have their own `get-directories` trampoline entries
(lines 9062 for c1_1_0, 9769 for c1_1_1). **Only the c1_1_1 →
c1_0_4 trampoline fires** on the smoke's wasi:cli/run.run path.
The c1_1_0 trampoline never fires — that adapter is upstream of
the smoke and its preopens flow goes through a different code
path (or is elided by the wac composition for this smoke).

## 4. Attribution vector V6 for Phase 2ℓ.11

### 4.1 Load-bearing observation

The `[method]descriptor.get-type` trampoline returns byte-correct
`Result<DescriptorType::Directory, _>` at the p1 adapter's return-
area. The disc guard passed. The 2-byte memcpy is validated
symmetric. Yet the p1 adapter's next action is a Rust panic.

### 4.2 Candidate causes for V6

**V6a (leading) — p1 adapter's `unreachable!()` on DescriptorType
inner tag.** The p1 adapter (linked into the smoke via
cargo-component's wasi-preview1-component-adapter) contains
code-generated dispatch on `DescriptorType`. If the adapter was
generated against a WIT snapshot where `DescriptorType` had a
different variant ordering / count than the wasi-rs shim's export
(0.2.3), the dispatch may hit `unreachable!()` on tag 3 (currently
`directory` in the shim's WIT ordering, but potentially `fifo` or
`unknown` in the adapter's dispatch table).

**Falsifier for V6a:** dump the p1 adapter (`c1_1_0_:1` or
`c1_1_1_:3` — whichever is on the load-bearing path). Grep the
disassembly for the `[method]descriptor.get-type` return-value
dispatch. If the dispatch table has fewer entries than 8 (the
number of DescriptorType variants in the current WIT), V6a is
confirmed and the fix is either (a) upgrade the adapter's WIT
snapshot to match, or (b) have the shim return a "safer" tag
(e.g., always tag 6 = `regular-file`) as a workaround.

**V6b — Handle table lookup mismatch on handle=1.** The trampoline
`_translateHandle(0, 0, _a0, true)` at line 9644 unconditionally
passes `_a0` (= handle=1) through as-is (per the P2ℓ.5 comment
"handle passes through unchanged (wac-plug shares the exporter's
resource table)"). If the wac-plug composition does NOT actually
share the resource table between c1_1_1's p1 adapter and c1_0_4's
shim, then handle=1 in the p1 adapter's view refers to a DIFFERENT
descriptor than handle=1 in the shim's view. get-type would return
Directory for the shim's handle=1, but the p1 adapter would then
try to use it as a different descriptor kind. Trap on the next
resource-drop or method dispatch.

**Falsifier for V6b:** trace the handle table id at both ends.
`_translateHandle` and `_rt_inline_s1_0_4__t25` (the shim's
resource table) should be the SAME table object as the p1
adapter's descriptor table if wac-plug shares them.

**V6c — cabi_post side-effect on handle validity.** The trampoline
calls `if (_cabiPost) _cabiPost(_dstRetPtr)` unconditionally on
the shim's side (line 9648) — this deallocates the shim's
return-area heap slab. If `_cabiPost` for `get-type` ALSO invalidates
the descriptor handle (unlikely but possible for guest-owned
resources), then subsequent handle lookups would fail. Less
likely than V6a/V6b but cheap to falsify.

**V6d — p1 adapter's own trap on empty preopens after all.**
Because we've been chasing the "preopen name" issue, we might
have missed a different loop entirely. But the traces are clear
(`_p=1114184 _l=1`, `_hIn=1 _sPtr=1114144 _sLen=7`) — the list has
1 element, name "/models" — so V6d is REFUTED.

### 4.3 Precise fix locus estimate for V6

If V6a: fix is on the SMOKE / cargo-component side, not
wit-js-bindgen. Regenerate the smoke's wasi-preview1 adapter with
a newer WIT snapshot. Rebuild the smoke.

If V6b: fix is in wit-js-bindgen's resource table wiring. The
current Phase 2ℓ.5 pass-through assumption is wrong for cross-scope
resource ownership; would need per-scope handle translation.

Either way, Phase 2ℓ.10 has closed the V5 scope-memory bug it was
scoped to close.

## 5. Ceiling verdict + Option E deployment status

* Phase 2j's 60× interpreter-vs-direct-ORT ceiling — the value the
  Phase 2ℓ arc was designed to reproduce end-to-end in cognition —
  **remains UNVALIDATED.** The wall-time / inference-time numbers
  in §3.1 are still traps at (a newly-refined) pre-preopen-walk
  site.
* **Option E is NOT deployed in cognition's ORT adopt lane.** Phase
  2ℓ.10 closed a load-bearing correctness gap (host-primitive wrapper
  memory-scope) that was cross-cutting for every wac-plug'd component
  in the composition. But the load-bearing END-TO-END trap is now
  V6, not V5.
* Handoff for TVM + ExecuTorch adopt lanes is NOT unblocked yet.
  Those lanes use the same wit-js-bindgen transpile pipeline; the
  Phase 2ℓ.10 fix will be applied uniformly once they revendor.
  Their traps (if any) will need separate diagnosis after the P2ℓ.11
  V6 fix.

## 6. Files touched

**wit-js-bindgen (main, PUSHED):**

* `main` fast-forwarded to `d9a77b2` (was `b5b6dd4`).
* `feat/option-e-phase2l10-per-scope-wrappers` also at `d9a77b2`.
* `src/emit/js.rs`: +176 / -6 — `emit_import_body_mem`,
  `emit_import_result_mem`, `emit_scoped_ctor_body`,
  `emit_scoped_method_body`. Existing callers threaded through
  the new mem-parameterised path via `mem_expr = "_memory"` /
  `rlc_expr = "_realloc"` — output byte-identical for root scope.
* `src/emit/transpile.rs`: +324 / -1 — `emit_scoped_bag_wrapper`,
  `resolve_import_ref`, `parse_wasm_imports_ref`,
  `parse_js_string_literal` + `ImportRefKind` enum. Interception
  in `emit_one_core_instance`'s FromExports arm.
* `tests/transpile.rs`: +119 / -0 —
  `shape_option_e_phase2l10_nested_bag_uses_scope_bound_wrapper`.
* No fixture WATs added — the shape test targets the existing
  cognition adopt fixture.

**Cognition (local main, UNPUSHED):**

* `web/public/runtime/wasi-nn-ort-smoke.adopt.hostboundary.transpiled.mjs.pin`
  — wit-js-bindgen SHA bumped from `b5b6dd4` to `d9a77b2`.
  Output hash CHANGED from `2df7d8d8…` to `d7a09412…` (the
  emitter now writes scoped closures at every nested from-exports
  bag that reaches a host-import wrapper).
* `web/public/runtime/wasi-nn-ort-smoke.adopt.hostboundary.transpiled.mjs`
  — regenerated 736 KB output (untracked per `.gitignore`). Diff
  vs pre-P2ℓ.10 is confined to `_bag[…]` install sites — wrapper
  definitions at the `_wasmImports[<ns>][<name>] = …;` declarations
  are unchanged. Trace instrumentation used for §3.2 diagnosis
  was removed before regen.
* `docs/wasmcm-interpreter-replacement-option-e-phase2l10-landing.md`
  — this document.

**wasi-rs / wasmtime:** NOT modified. Phase 2ℓ.8 breadcrumb branch
`feat/wasi-rs-boot-time-breadcrumbs` at `~/git/wasi-rs` retained
for reuse on Phase 2ℓ.11's V6 diagnosis (though the current
`dist/wasi_p2_filesystem.component.wasm` is the pre-breadcrumb
build; Phase 2ℓ.11 will need to rebuild with instrumentation if
it needs shim-side traces).

**Peer's Lane 2 f16 WIP (`web/src/embed-e5/`, `web/src/embed/`):**
UNTOUCHED. Peer's `crates/executorch-runtime-native/README.md`,
`web/public/runtime/gliner-reference_gliner.json` also untouched.

## 7. Session notes

wit-js-bindgen working tree at session start: clean on `main` @
`b5b6dd4` (Phase 2ℓ.9's fast-forward), plus a stash
`phase-2l9-enum-wip-uncommitted` retained from Phase 2ℓ.9 (peer's
async / JSPI WIP). The Phase 2ℓ.10 commit applies cleanly on top
of `b5b6dd4` and does not touch any of that async surface —
transpile.rs additions are all confined to the new
`emit_scoped_bag_wrapper` interception + look-up helpers; js.rs
additions are memory-parameterised siblings of existing functions.
Peer's stash re-applies cleanly on top of `d9a77b2`.

## 8. Cross-refs

* Parent (Phase 2ℓ.9 landing):
  [`wasmcm-interpreter-replacement-option-e-phase2l9-landing.md`](./wasmcm-interpreter-replacement-option-e-phase2l9-landing.md)
* Grandparent (Phase 2ℓ.8 breadcrumb diagnosis):
  [`wasmcm-interpreter-replacement-option-e-phase2l8-breadcrumb-diagnosis.md`](./wasmcm-interpreter-replacement-option-e-phase2l8-breadcrumb-diagnosis.md)
* Great-grandparent (Phase 2ℓ.7 landing):
  [`wasmcm-interpreter-replacement-option-e-phase2l7-landing.md`](./wasmcm-interpreter-replacement-option-e-phase2l7-landing.md)
* Root trap diagnosis:
  [`wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md`](./wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md)
* wit-js-bindgen fix commit:
  `feat(transpile): Option E Phase 2ℓ.10 — per-scope host-import wrappers`
  at `tegmentum/wit-js-bindgen`, commit `d9a77b2`.
* Previous wit-js-bindgen pin (post-Phase 2ℓ.9): `b5b6dd4`.
* New wit-js-bindgen pin (post-Phase 2ℓ.10): `d9a77b2`.
