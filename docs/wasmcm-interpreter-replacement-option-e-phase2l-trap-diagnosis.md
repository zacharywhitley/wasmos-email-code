# Option E Phase 2ℓ — host:onnx-runtime outer-boundary trap diagnosis

**Date:** 2026-08-17.
**Status:** DIAGNOSIS ONLY. No fix attempted this pass.
**Verdict:** Phase 2ℓ traps at the SAME pre-adapter `unreachable`
observed in Phase 3 (Gap D). The compose recipe's premise —
"routing around the ORT-wasm producer bypasses Gap D" — is FALSIFIED.
The trapping code lives BELOW the ORT boundary in the shared
p1→p2 preview-adapter path present in both compose recipes.
**Not a new Gap class:** this IS Gap D, resurfacing at the same
site.
**Parent handoff:** [Phase 3 §6.1](./wasmcm-interpreter-replacement-option-e-deployment-phase3.md#6-handoff--what-remains-for-the-next-session).
**Prior compose scaffolding:** [`scripts/compose-runtime-ort-hostboundary.sh`](../scripts/compose-runtime-ort-hostboundary.sh),
[`scripts/transpile-runtime-ort-hostboundary.sh`](../scripts/transpile-runtime-ort-hostboundary.sh),
[`web/src/runtime/onnx-runtime-host.js`](../web/src/runtime/onnx-runtime-host.js),
[`web/test/bench-runtime-wasi-nn-ort-hostboundary.mjs`](../web/test/bench-runtime-wasi-nn-ort-hostboundary.mjs).

---

## 0. TL;DR

1. Ran the Phase 2ℓ bench under instrumentation. Trap surfaces as
   `RuntimeError: unreachable` inside a single wasm module (Node's
   `wasm://wasm/0001d016`) at `wasm-function[118]`, with a
   ten-frame call chain rooted at `wasm-function[119]`.
2. Last successfully-completed guest-visible primitive:
   `wasip2:host/primitives@0.1.0::fs-preopen-name(0) -> "/models"`.
   Trap fires within microseconds of return, before any `fs-open`
   dispatch and before any `host:onnx-runtime/runtime@0.1.0::*` call.
3. This is BYTE-IDENTICAL to the Phase 3 §4 Gap D characterisation:
   same trap class (`unreachable`), same pre-trap trace
   (`args-* → env-count → fs-preopen-count → fs-preopen-name(0)`),
   same "no fs-open fires, no host:onnx-runtime primitive fires"
   downstream. The Phase 2ℓ compose recipe did not touch the
   trapping code.
4. Trap class: NOT a new Gap E and NOT a Gap F (upstream). It is
   Gap D itself, cognition-fixable, with fix scope in the p1
   adapter / wasi-preview1-cm layer.

---

## 1. Reproduction

```
$ cd ~/git/cognition
$ node web/test/bench-runtime-wasi-nn-ort-hostboundary.mjs
bench-runtime-wasi-nn-ort-hostboundary: promisingFn threw: unreachable
RUN: inference_ms=NaN wall_ms=164.3 compile_ms=7.0 instantiate_ms=6.5 \
     prewarm_ms=134.0 promising_reachable=true argmax=-1 \
     argmax_value=NaN samples=0 outcome=threw path=hostboundary \
     outcome_detail="unreachable"
CORR: argmax=-1 argmax_expected=470 pass=false
```

Node v26.5.0 (JSPI stable — the `--experimental-wasm-jspi` flag was
removed at v26, per Node's `bad option: --experimental-wasm-jspi`).
The pin file's build (wit-js-bindgen @ `4232ce4`, generated
2026-08-17T01:13:21Z) matches the artifact tested.

**Structural pre-checks pass:**
* `instantiate_ms = 6.5` — chain-instantiate completes.
* `promising_reachable = true` — `WebAssembly.promising` wrapping of
  `wasi:cli/run@0.2.3#run` succeeds; the export is the raw wasm
  function, escape hatch works.
* `prewarm_ms = 134` — `ort.InferenceSession.create` completes
  (pre-warm cache populated before wasm entry).

So instantiate and the JSPI escape hatch are healthy. The trap is
purely runtime, inside the guest's `wasi:cli/run#run` execution.

## 2. Instrumented trace (last-successful → trap)

Ran through `/private/tmp/…/scratchpad/bench-instrumented.mjs` — a
standalone reproducer that wraps every `wasip2:host/primitives@0.1.0`
and `host:onnx-runtime/runtime@0.1.0` primitive with `console.error`
entry / exit / return logging (with timestamps). No changes were
made to `web/src/runtime/onnx-runtime-host.js` or the bench driver.

Full log at `/tmp/phase2l-trap-diagnosis.log`. Salient portion:

```
[   150.40] BEGIN promisingFn (wasi:cli/run#run)
[   150.97] #1 ENTER p2.args-count()
[   150.99] #1  EXIT p2.args-count -> 2
[   151.22] #2 ENTER p2.args-get(0)
[   151.25] #2  EXIT p2.args-get -> "/models/mobilenetv2.ort"
[   151.47] #3 ENTER p2.args-get(1)
[   151.48] #3  EXIT p2.args-get -> "/models/mobilenetv2_sample.bin"
[   151.59] #4 ENTER p2.args-count()   ← duplicate call: probe by wasi-rs
[   151.60] #4  EXIT p2.args-count -> 2
[   151.60] #5 ENTER p2.args-get(0)
[   151.61] #5  EXIT p2.args-get -> "/models/mobilenetv2.ort"
[   151.61] #6 ENTER p2.args-get(1)
[   151.61] #6  EXIT p2.args-get -> "/models/mobilenetv2_sample.bin"
[   151.79] #7 ENTER p2.env-count()
[   151.80] #7  EXIT p2.env-count -> 0
[   152.35] #8 ENTER p2.fs-preopen-count()
[   152.36] #8  EXIT p2.fs-preopen-count -> 1
[   152.52] #9 ENTER p2.fs-preopen-name(0)
[   152.54] #9  EXIT p2.fs-preopen-name -> "/models"
[   153.04] promisingFn THREW: RuntimeError: unreachable
    at wasm://wasm/0001d016:wasm-function[118]:0x447a
    at wasm://wasm/0001d016:wasm-function[102]:0x2ad1
    at wasm://wasm/0001d016:wasm-function[114]:0x2ee5
    at wasm://wasm/0001d016:wasm-function[112]:0x2ec9
    at wasm://wasm/0001d016:wasm-function[110]:0x2c8b
    at wasm://wasm/0001d016:wasm-function[109]:0x2c25
    at wasm://wasm/0001d016:wasm-function[124]:0x5007
    at wasm://wasm/0001d016:wasm-function[156]:0x5c96
    at wasm://wasm/0001d016:wasm-function[155]:0x5c4e
    at wasm://wasm/0001d016:wasm-function[119]:0x44cf
[   153.08] TOTAL CALL COUNT = 9
```

**Zero calls to any `host:onnx-runtime/runtime@0.1.0::*` primitive.**
The ORT host binding's static-load / method-run / method-input-names
functions are never invoked. Trap fires cleanly inside the wasi
substrate.

## 3. Cross-reference against the transpiled output

The trap frame identifies a single wasm module (`0001d016`) — one of
the 24 core modules the transpile compiles — with at least 156
functions and a chain of ten cross-function calls leading to the
trap. Cross-referencing with the compose input sizes:

| Artifact | Bytes | Role |
| --- | ---: | --- |
| `wasi_nn_ort_mobilenet_smoke.wasm` (smoke consumer) | 186 427 | wasip1 + wasmtime p1→p2 adapter |
| `wasi_nn_ort_component.wasm` (satisfier) | 110 032 | wasip1 + wasmtime p1→p2 adapter |
| `wasi_stack.wasm` (wasi-rs shim stack) | 158 989 | pure-p2, adapts wasi:*@0.2.3 ↔ wasip2:host/primitives |
| `terminal_null_shim.wasm` | ~small | terminal-* only |

The wasmtime `wasi_snapshot_preview1` p1→p2 preview adapter carries
~200-400 fns compiled from Rust; either the smoke or the satisfier's
inner adapter module fits the 156+-fn signature. `wasi_stack.wasm` is
pure-p2 (no wasip1 surface — it EXPORTS `wasi:filesystem/preopens`
directly), so the trap is NOT in the wasi-rs filesystem shim; it is
in the wasmtime p1 adapter embedded in one of the two `cargo
component build`'d consumers.

`wasi_stack.wasm` responded correctly to
`fs-preopen-count → 1` and `fs-preopen-name(0) → "/models"` before
the trap — the wasi-rs pathway is HEALTHY on the returning side.
The trap is on the CALLER side, inside the p1 adapter that consumes
those return values and walks the preopen list.

The transpiled `.mjs` (`wasi-nn-ort-smoke.adopt.hostboundary.
transpiled.mjs`, 696 KB, 24 core modules) contains:

```js
// line 8069+ — the async import bindings
_wasmImports["host:onnx-runtime/runtime@0.1.0"]["[static]session.load"] =
    new WebAssembly.Suspending(async (...args) => {
        const _cls = (imports["host:onnx-runtime/runtime@0.1.0"] ?? {}).Session;
        if (!_cls) throw new Error("missing imported class: host:onnx-runtime/runtime@0.1.0.Session");
        ...
    });
```

Note the wit-js-bindgen emitter, under `--async-imports`, expects a
**CLASS-shaped** binding — `imports.Session.load(...)` with a static
method — whereas `web/src/runtime/onnx-runtime-host.js` supplies a
**FLAT** binding — `imports["[static]session.load"](...)`. This
would surface as `"missing imported class: …Session"` when
`session::load` is first invoked. It is a SEPARATE downstream bug,
NOT the trap under diagnosis — the guest never reaches `session::load`
because Gap D fires first. Recording it here so the future fix pass
doesn't get whiplash after Gap D closes:

* **Downstream binding-shape mismatch (Phase 2ℓ.3):** the emitter
  expects `imports["host:onnx-runtime/runtime@0.1.0"].Session` as a
  class with `.load` static + `.inputNames()`, `.outputNames()`,
  `.run()` instance methods; the current binding provides a flat
  bag of `"[static]session.load"`, `"[method]session.*"` keys. This
  is a shape mismatch with the wit-js-bindgen emitter at
  `4232ce4`. Fix scope: rewrite `createOnnxRuntimeHost` to return
  `{ Session: class { static async load(bytes) { … } async run(…) { … } … } }`.
  ~50 LOC in `web/src/runtime/onnx-runtime-host.js`. Purely
  cognition-side.

## 4. Comparison with Phase 3 §4 Gap D

| Signal | Phase 3 §4 (WebGPU-outer, Gap D) | Phase 2ℓ (host-boundary) |
| --- | --- | --- |
| Trap class | `unreachable` | `unreachable` |
| Last host-primitive call | `fs-preopen-name(0) → "/models"` | `fs-preopen-name(0) → "/models"` |
| Next call after trap | (none — trap before any `fs-open`) | (none — trap before any `fs-open`) |
| `promising_reachable` | true | true |
| `instantiate_ms` | 22.7 ms | 6.5 ms (smaller composition — 24 vs 27 modules) |
| ORT-wasm producer plugged? | YES (WebGPU-outer) | NO (host-boundary) |
| WebGPU imports? | YES (browser:webgpu@0.8.0) | NO |
| Result | trap | trap (same site) |

The variables that DIFFER between Phase 3 and Phase 2ℓ (compose
recipe, outer boundary interface, whether ORT-wasm producer is
plugged) had NO effect on the trap. The variables that are the
SAME (smoke consumer's p1 adapter, satisfier's p1 adapter,
wasi_stack.wasm) are the ones the trap depends on. Falsifies the
Phase 2ℓ compose-recipe hypothesis.

## 5. Ranked root-cause hypotheses

Ordered by likelihood given the observed trap-frame chain
(10 fns inside one module, entered via fn 119, trapping at fn 118,
after preopen enumeration).

### H1 — Byte-layout mismatch: `wasi:filesystem/preopens` return ↔ p1 adapter's expected preopen record shape (HIGHEST)

The p1 adapter's `Descriptors::new` reads the preopen list returned
from a p2 `preopens/get-directories` call and interprets each entry's
bytes as its own internal `Descriptor` record. If the wasi-rs
filesystem shim (`wasi_stack.wasm::wasi:filesystem/preopens@0.2.3`)
lays those bytes out with different field order, alignment, or
sentinel values than the p1 adapter expects, `Descriptors::new`
hits a sentinel `unreachable!()` on the mis-parsed record.

* **Fix scope:** ~10-50 LOC in wasi-rs's `wasi-p2-filesystem-cm`
  (upstream at `~/git/wasi-rs/crates/wasi-p2-filesystem-cm/`). Also
  requires reading the wasmtime `wasi-preview1-component-adapter`
  source (`~/git/wasi-rs/crates/wasi-preview1-cm/` if forked, or
  the upstream `wasmtime-wasi-preview1-cm` crate) to identify the
  exact expected byte layout.
* **Falsifier:** print the raw bytes wasi-rs returns from
  `preopens/get-directories`, print what the adapter reads back
  post-`Descriptors::new`, diff.
* **Confidence:** high — this hypothesis fits the trap-frame chain
  (a 10-fn deep record-walk pattern), the timing (immediate on
  first fd op), and Phase 3 §4.4's independent read of the same
  path.

### H2 — p1 adapter's `BumpAlloc` globals not initialised (MEDIUM)

The p1 adapter uses two mutable wasm globals (`internal_state_ptr`,
`allocation_state`) as a bump-alloc state machine. Under the
wasmtime CLI runtime these get initialised by the adapter's own
start-function; under wit-js-bindgen's chain-instantiate the start
section MAY execute in the wrong order relative to when
`_initialize` should have run. Gap C's reactor-init pass fires only
on modules exporting `_initialize`/`_start`; the smoke's inner
adapter modules export neither, so Gap C is silent (correctly).
If the adapter expects its globals to be non-sentinel on first
touch, first fd op traps.

* **Fix scope:** either extend the wit-js-bindgen `deferred_starts`
  detector (Gap C machinery) to recognise the p1 adapter's start
  section as needing pre-user-export invocation, OR change the p1
  adapter to lazy-init its globals on first read. Latter is
  ~5 LOC in the adapter's `BumpAlloc::alloc`; former is ~50 LOC in
  wit-js-bindgen's `walker.rs` + `transpile.rs`. If former, that IS
  a wit-js-bindgen change — call it a Gap E on the wit-js-bindgen
  side.
* **Falsifier:** inspect the trap frames' wasm-function[118] body
  in `wasm-tools print` and check whether it reads either global
  before the first store. If yes, this hypothesis is confirmed.
* **Confidence:** medium — plausible but Phase 3 §1.4 already
  audited reactor-init exports and found zero. Would require the
  adapter to have a NON-`_initialize` start section that Gap C
  chose to leave alone. Possible but not the primary suspect.

### H3 — `cabi_realloc` re-entrant call trips a lazy-`__wasm_call_ctors` guard (LOW)

The main module's `cabi_realloc` may guard against pre-ctor calls
with a global-check pattern (`if !__wasm_ctors_ran__ { unreachable
}`). If `Descriptors::new` calls back into the main module's
`cabi_import_realloc` before the ctors have run in the transpile's
chain-instantiate order, that guard fires.

* **Fix scope:** either arrange for `__wasm_call_ctors` to run
  before any user export (wit-js-bindgen work — related to Gap C
  but broader), OR make the main module's `cabi_realloc` not
  depend on ctor state (cargo-component / wit-bindgen upstream).
* **Falsifier:** `wasm-tools print` the main module's
  `cabi_realloc` body; look for a `global.get; i32.eqz; if
  unreachable end` prologue. If absent, this hypothesis is
  refuted.
* **Confidence:** low — trap would normally fire at the FIRST call
  through cabi_realloc, but our stack shows successful primitive
  returns preceded the trap, so cabi_realloc has been called at
  least once by then without tripping.

### H4 — Composition-level init step missing from the compose scripts (LOW)

`wac plug` composition may need an explicit init step that Phase 2ℓ's
script does not emit. E.g., a synthetic start-function alias.

* **Fix scope:** modify `scripts/compose-runtime-ort-hostboundary.sh`
  to emit an additional wac step, ~5-10 LOC. Requires understanding
  what wac would want to see. Likely small if the fix exists.
* **Falsifier:** compare the composed adopt's core-module start
  sections against the wit-js-bindgen fixture at
  `tests/fixtures/wat/85-reactor-init.wat` (the Gap C round-trip
  fixture). If none match, this is not the fix.
* **Confidence:** low — Phase 3 §1.4 audited the 27-module
  WebGPU-outer variant and found zero start sections and zero
  `_initialize`/`_start` exports. The 24-module Phase 2ℓ variant
  will look identical.

## 6. Is this Gap E, Gap F, or Gap D?

**Gap D.** Same trap class, same location, same pre-trap trace as
Phase 3 §4. Phase 2ℓ's compose recipe did not route around it
because the recipe changed the OUTER boundary (host:onnx-runtime
instead of browser:webgpu) but did NOT change the INNER p1 adapter
path that the trap lives in. The ORT-wasm producer was never on
the trap's call chain in the first place — Phase 3 §4.3's
"Not a WebGPU-bridge issue" audit is confirmed independently by
Phase 2ℓ's trap firing in the ABSENCE of any WebGPU wiring.

Explicitly NOT a new gap class:
* Not Gap E (a distinct cognition-side blocker).
* Not Gap F (upstream in wit-js-bindgen or wasm-cm).
* Not a JSPI-lifecycle trap (would surface as `"trying to suspend
  without a promising frame"`, not `"unreachable"`).
* Not a binding-shape mismatch (would surface as
  `"missing imported class: …Session"`, and would surface AFTER
  session::load was invoked — but session::load is never called).

## 7. Fix scope estimate

Ordered by cost, ascending:

| Fix | LOC | Location | Value |
| --- | ---: | --- | --- |
| Add instrumentation to p1 adapter's `unreachable!()` bodies to identify the exact branch (per Phase 3 §6.1) | ~30 | `wasi-preview1-component-adapter` upstream (or fork) | Identifies the specific H1/H2/H3 branch — turns a hypothesis space into a fix target |
| H1 fix (byte-layout alignment) | ~10-50 | `~/git/wasi-rs/crates/wasi-p2-filesystem-cm/` | Closes Gap D for all adopt lanes (ORT, TVM, ExecuTorch) |
| H2 fix (BumpAlloc lazy-init in adapter) | ~5-30 | `wasi-preview1-component-adapter` upstream | Closes Gap D + hardens the adapter for future transpile-driven use |
| H2 alternative (extend Gap C detector for start-section-only modules) | ~50-100 | `~/git/wit-js-bindgen/src/component/walker.rs` + `emit/transpile.rs` | Closes Gap D + generalises reactor-init handling |
| Downstream Phase 2ℓ.3 binding-shape mismatch | ~50 | `web/src/runtime/onnx-runtime-host.js` | Only becomes reachable AFTER Gap D closes |

## 8. Recommendation

**Pause the Phase 2ℓ arc.** Its stated premise — "cheap route around
Gap D by removing the ORT-wasm producer" — is falsified. The compose
recipe is well-formed and the transpile output is well-formed;
they simply don't touch the trapping code.

Next steps in priority order:

1. **Diagnose Gap D per Phase 3 §6.1.** Instrument the p1 adapter's
   `unreachable!()` bodies, rebuild the smoke and satisfier, re-run
   the Phase 2k WebGPU-outer bench (or the Phase 2ℓ host-boundary
   bench — either surfaces the same trap under the same conditions,
   so pick whichever is faster to rebuild). This work is upstream
   from Phase 2ℓ and unblocks every adopt lane.
2. **After Gap D closes**, fix the Phase 2ℓ.3 binding-shape
   mismatch (the FLAT vs. CLASS ORT binding — see §3). The
   compose+transpile pipeline is otherwise ready.
3. **A/B measurement remains blocked.** Phase 2k §5.2's 2-6×
   interpreter-vs-transpile projection cannot be validated until
   the guest completes inference on any transpile-driven path.

## 9. Files touched (Phase 2ℓ diagnosis)

**Cognition (local, unpushed):**
* `docs/wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md`
  — this document.

**Cognition (NOT modified per brief):**
* `web/src/runtime/onnx-runtime-host.js` — instrumentation lived in a
  standalone scratchpad reproducer (`/private/tmp/…/bench-
  instrumented.mjs`), not in the tracked source.
* `web/test/bench-runtime-wasi-nn-ort-hostboundary.mjs` — untouched.
* `scripts/compose-runtime-ort-hostboundary.sh` — untouched.
* `scripts/transpile-runtime-ort-hostboundary.sh` — untouched.
* `web/public/runtime/wasi-nn-ort-smoke.adopt.hostboundary.
  transpiled.mjs` — untouched (regenerated from build inputs).
* Peer's Lane 2 f16 work under `web/src/embed-e5/`,
  `web/src/embed/` — untouched (peer's untracked WIP).

**wit-js-bindgen:** NOT touched.

## 10. Cross-refs

* Parent (Phase 3 handoff): [`wasmcm-interpreter-replacement-option-e-deployment-phase3.md`](./wasmcm-interpreter-replacement-option-e-deployment-phase3.md)
* Phase 2k arc closure: [`wasmcm-interpreter-replacement-option-e-phase2k.md`](./wasmcm-interpreter-replacement-option-e-phase2k.md)
* wit-js-bindgen pin (unchanged from Phase 3): `4232ce425a42ed430ba4161b168bb038ac1ee7d5`
* Raw trap log (session-scoped): `/tmp/phase2l-trap-diagnosis.log`
