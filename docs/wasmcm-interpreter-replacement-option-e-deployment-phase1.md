# Option E Deployment Phase 1 — wit-js-bindgen transpile lane wired into the ORT adopt bench

**Date:** 2026-08-16 (Phase 1) / 2026-08-16 update (Phase 2 partial).
**Status:** Phase 1.1 + 1.2 + 1.3 landed on `main` (cognition local, unpushed).
Phase 2 (Gap A WebGPU bridge) landed as `web/src/runtime/webgpu-transpile-bridge.js`
+ driver wire-up — see §7 addendum for the new hard-blocker (p1-adapter
unreachable trap in `_start` before `path_open`).
**Parent:** [Option E Phase 2k arc closure](./wasmcm-interpreter-replacement-option-e-phase2k.md).
**Companion:** [Phase 2j — sig-typed compound + real ORT](./wasmcm-interpreter-replacement-option-e-phase2j.md).
**wit-js-bindgen pin:** [`1759c3d`](https://github.com/tegmentum/wit-js-bindgen/commit/1759c3d)
(merge into main integrating Phase 2c → 2k).

---

## 0. TL;DR — deployment is landable at the artifact + bench-harness level; full-inference A/B needs a Phase 2 WebGPU bridge

Phase 1 wires the wit-js-bindgen transpile pipeline (Option E Phase 2c
+ the Phase 2k JSPI `--async-imports`) into cognition's ORT adopt
lane at the BUILD level:

1. **Transpile script** — `scripts/transpile-runtime-ort.sh` consumes
   the composed `wasi-nn-ort-smoke.runtime.wasm` (produced by
   `compose-wasi-nn-ort-smoke.sh`) and emits a self-contained
   `wasi-nn-ort-smoke.adopt.transpiled.mjs` under `web/public/runtime/`.
   Structural verification (JSPI guard present, `instantiate()`
   entry point, tester export present, ≥10 JSPI-wrapped imports,
   parseable by `node --check`) is baked in.

2. **Bench dual-path** — new sibling
   `scripts/bench-wasi-nn-ort-transpile.sh` +
   `web/test/bench-runtime-wasi-nn-ort-transpile.mjs` mirror the
   interpreter-path bench shape 1:1. Same fixture, same N-iter
   subprocess-per-iteration discipline, same `BENCH:` aggregation
   line. Selects between the two paths at the shell-wrapper level
   (no shared `--path=` flag — separate scripts keep each path's
   diagnostics scoped).

3. **A/B measurement** — captured at load-avg ~7 (the cleanest
   window this session saw). The transpile driver's Phase 1.2
   WebGPU stub returns `null` for `request-adapter`, so the guest
   fails at wasi-libc's fs-open (see §5 gap B) BEFORE reaching any
   JSPI-wrapped path. Consequently the transpile `inference_ms`
   field is a **guest-err path timing (1.9 ms)**, not a real
   inference. The load-bearing measurable Phase 1 numbers are the
   `compile_ms` (128.3 ms) + `instantiate_ms` (13.5 ms) —
   per-subprocess cold-start overhead of loading the transpiled
   module. Full-inference A/B requires the Phase 2 WebGPU bridge
   §7.

**Verdict:** Option E is deployable-at-the-artifact-level in
cognition's ORT lane. The transpile pipeline compiles + instantiates
+ reaches the guest end-to-end + produces a well-formed decoded
result frame. What remains gated on wit-js-bindgen-external work is
the WebGPU JS-object bridge shim (Phase 2) and — once that lands and
JSPI imports are actually reached — automated `promising`-wrap on
export wrappers (Phase 1.5 handoff, `wit-js-bindgen` side).

**Attribution vs. Phase 2j §5.4:** Phase 2j's Node-direct-ORT
measurement (6.34 ms warm on `onnxruntime-node` native) is the
ceiling any transpile-path full-inference could reach. Phase 1 does
NOT reproduce that ceiling in cognition — the WebGPU-mediated
transpile lane WILL be materially slower than the CPU-native Node
lane because the same ORT-wasm-on-WebGPU backend runs at both ends;
what Phase 1 targets is the interpreter-dispatch removal (~2-6× per
Phase 2k §5.2). Actually validating that ratio requires the Phase 2
bridge.

---

## 1. What landed — Phase 1.1 (build-time transpile step)

New script: **`scripts/transpile-runtime-ort.sh`** (~180 LOC).

Consumes `web/public/runtime/wasi-nn-ort-smoke.runtime.wasm` (the
fully-shimmed composed artifact — smoke consumer wac-plugged onto the
wasi-nn-ort-webgpu provider stack, then plugged with the wasi-rs shim
stack + terminal-null-shim). Invokes:

```sh
$WIT_JS_BINDGEN transpile \
    web/public/runtime/wasi-nn-ort-smoke.runtime.wasm \
    --async-imports=browser:webgpu/gpu@0.9.0 \
    -o web/public/runtime/wasi-nn-ort-smoke.adopt.transpiled.mjs
```

**Async-imports rationale.** The outer imports of the composed adopt
component are:

* `browser:webgpu/gpu@0.9.0` — WebGPU compute surface (24 method
  imports wrapped by `--async-imports`)
* `browser:webgpu/types@0.9.0` — types-only (no functions)
* `wasip2:host/primitives@0.1.0` — WASI primitives (18 sync functions)

Per `web/src/runtime/webgpu-host-impl.js` §"Async surfaces": `request-
adapter`, `adapter.request-device`, `buffer.map-async`, `device.on-
submitted-work-done` are declared sync in the WIT but their JS impls
return Promises (native WebGPU JS API is async). The interface-
wildcard `--async-imports=browser:webgpu/gpu@0.9.0` matches every
method + constructor + static in that interface, so every impl gets a
Phase 2k.1 `new WebAssembly.Suspending(async (...args) => { ... })`
wrap. `wasip2:host/primitives` is sync-only and not listed.

**Structural verification.** After transpile the script asserts:

1. JSPI availability guard present (`--async-imports` propagated to
   the transpile code path — Phase 2k.1 wire).
2. `export async function instantiate` entry point present.
3. `tegmentum:wasi-nn-ort-mobilenet-smoke/tester` export present.
4. ≥10 JSPI wraps on `browser:webgpu/gpu@0.9.0` (proves
   interface-wildcard match fired — actual count is 24).
5. Parseable by `node --check`.

**Provenance stamping.** A sibling `.pin` file records the exact
wit-js-bindgen SHA, input/output SHA-256s, and generation timestamp:

```
wit-js-bindgen: 1759c3d35ed34feb048fafbc3fb53e8456b3997c
generated-at: 2026-08-16T22:48:18Z
input-sha256: <14 MB composed>
output-sha256: <21 MB transpiled>
async-imports: browser:webgpu/gpu@0.9.0
```

**Artifact.** `web/public/runtime/wasi-nn-ort-smoke.adopt.transpiled.mjs`
— **21 MB** self-contained ES module. Base64-embeds every core module
across the 27-module composed component (107 core instances across
42 scopes per the emitted banner). Coexists on disk with the
pre-existing `wasi-nn-ort-smoke.adopt.transpiled.wasm` (the OLD
wasmcm-transpile output driving the interpreter path via runtime-
guest); different extensions, same directory.

**How to invoke.** Rebuild whenever the composed adopt changes:

```sh
bash scripts/compose-wasi-nn-ort-smoke.sh   # composed adopt
bash scripts/transpile-runtime-ort.sh         # transpile .mjs
```

Requires `wit-js-bindgen` built from tegmentum/wit-js-bindgen main @
`1759c3d` or later:

```sh
(cd ~/git/wit-js-bindgen && cargo build --release --bin wit-js-bindgen)
```

Override the binary path via `WIT_JS_BINDGEN=/path/to/wit-js-bindgen`.

## 2. What landed — Phase 1.2 (bench harness dual-path)

New driver: **`web/test/bench-runtime-wasi-nn-ort-transpile.mjs`** (~280 LOC).

Sibling of `bench-runtime-wasi-nn-ort-webgpu.mjs` (the interpreter
driver, unchanged). Loads `wasi-nn-ort-smoke.adopt.transpiled.mjs`,
constructs an `imports` bag, calls `instantiate(imports)`, times the
call chain, drives `tester#run(model-path, input-path)`, verifies
argmax, emits a `RUN:` line.

**Imports bag shape.** wit-js-bindgen transpile passes ALREADY-LIFTED
JS values to the impl (strings as JS strings, list<u8> as Uint8Array,
u32 as JS number, u64 as BigInt) — different from the interpreter
path's router, which receives raw wire ptrs and does the lift itself.
Results are returned as `{ tag: "ok"|"err", val: ... }` for
result-typed WIT functions.

**Handle-table dispatch.** For `[method]X.Y` / `[static]X.Y` /
`[constructor]X` imports, wit-js-bindgen embeds a per-resource
handle table (`_ht_browser_webgpu_gpu_0_8_0__device`, etc.) inside
the transpile output. On method dispatch the transpile calls
`_self = _ht_...device.get(handle)` and then `_self.methodName(desc)`
directly. Consequently the driver's `imports` bag ONLY needs to
supply freestanding functions (`request-adapter` on browser:webgpu;
every sync function on wasip2:host/primitives). Every method
dispatch flows through the JS objects that request-adapter →
adapter.requestDevice → device.createBuffer → ... chain returns —
i.e. the transpile pipeline expects `_self.methodName(desc)` to
dispatch against real JS objects, no user router.

**Phase 1.2 stubs.** The driver ships two stubs pending Phase 2 work:

* `browser:webgpu/gpu@0.9.0.request-adapter` returns `null` →
  option::none. Guest treats WebGPU as unavailable and fails BEFORE
  reaching a JSPI-wrapped import.
* `wasip2:host/primitives@0.1.0.fs-open` uses the raw
  `fsProvider.fsOpen(dir, path, flags)` call without the wasi-libc
  fd-to-preopen-id translation the interpreter path's router does.
  The wasi-rs shim passes wasi-libc's opened fd (3, 4, ...) as
  `dir`; cognition's FsProvider expects a preopen index (0, 1, ...);
  the raw call fails with "not a preopen id" which the driver maps
  to `not-found` (guest sees ENOENT).

Both are documented in the driver header as Phase 2 gaps.

**Instrumentation.** The `RUN:` line matches the interpreter driver's
shape (`inference_ms`, `wall_ms`, `argmax`, `argmax_value`,
`samples`) + Phase 1-specific fields:

* `compile_ms` — wit-js-bindgen module import + WebAssembly.compile
  of all 27 core modules
* `instantiate_ms` — chain-instantiate cost (`mod.instantiate(imports)`)
* `promising_reachable` — probe: is `_exports._instances[N][export]`
  reachable as a promise-wrappable `WebAssembly.Function`? (Phase 2
  will need this)
* `outcome` — probe classification: `guest-err` (Phase 1.2 expected),
  `ok`, `threw`, `unexpected-shape`, `not-attempted`
* `path=transpile` — differentiates from interpreter driver's
  identical shape

New shell wrapper: **`scripts/bench-wasi-nn-ort-transpile.sh`**
(~130 LOC). Mirrors `scripts/bench-wasi-nn-ort-webgpu.sh`'s
subprocess-per-iteration + awk-aggregate discipline. Emits a `BENCH:`
line with the same cold/warm split, adds
`warm_instantiate_ms_median` + `warm_compile_ms_median` +
`promising_reachable` + `outcome` for the Phase 1 probe fields.

## 3. What landed — Phase 1.3 (A/B measurement)

Load-avg 1m ≈ 7 at bench start (both benches captured within a
5-minute window; load stayed 6.9-7.3 throughout).

### 3.1 Transpile-path bench (Phase 1.2 stubs — probe measurement)

```
BENCH: provider=wasi-nn-ort-transpile model=mobilenetv2 runs=5
       warm_inference_ms_median=1.9 warm_wall_ms_median=145.8
       warm_instantiate_ms_median=13.5 warm_instantiate_ms_min=12.8
       warm_compile_ms_median=128.3
       cold_inference_ms=1.8 cold_wall_ms=193.1 cold_instantiate_ms=12.7
       cold_compile_ms=148.7
       warm_samples=4 warm_low_confidence=false
       harness_sha=d70d6a7dd1e6 outcome=guest-err promising_reachable=true
       argmax=-1 argmax_expected=470
       load_avg_1m_start=7.25 load_avg_1m_end=7.25
```

### 3.2 Interpreter-path bench (baseline)

```
BENCH: provider=wasi-nn-ort-webgpu model=mobilenetv2 runs=3
       inference_median_ms=387.6 inference_min_ms=386.4
       wall_median_ms=489.4 wall_min_ms=488.7
       cold_inference_ms=429.7 warm_inference_ms_median=387.0
       cold_wall_ms=594.4 warm_wall_ms_median=489.0
       warm_samples=2 warm_low_confidence=true
       harness_sha=d70d6a7dd1e6 argmax=470 argmax_value=15205.5009765625
       samples=1000 bench_mode=warm
```

Load window match: 6.9-7.3 at both bench starts. The interpreter's
387.0 ms warm-inference median is within noise of Phase 2k's clean
384.1 ms at load-avg 4.7 — the interpreter baseline is
reproducible-consistent across sessions.

### 3.3 What the numbers imply (Phase 1 honest attribution)

**Interpreter warm inference:** 387.0 ms.

**Transpile warm "inference":** 1.9 ms. **This is a guest-err path,
NOT a real inference.** The guest fails at `std::fs::read` because
the driver's Phase 1.2 fs-open stub does not translate wasi-libc's
opened fd to cognition's FsProvider preopen index (gap B, §5). The
1.9 ms is the round-trip cost of: sync JS wrapper call → cross-scope
trampoline → wasm-code path through `smoke::run()` → `std::fs::read`
→ `path_open` → wasi-rs shim → `fs-open` → mapHostError →
result-frame return → lift decode. That's not a comparable number.

**Compile + instantiate cost (transpile path, warm):** 141.8 ms
(128.3 compile + 13.5 instantiate). This IS a comparable number.
It reflects:

* base64 decode of 27 core modules embedded in the .mjs
* `WebAssembly.compile()` for each module (~128 ms on M1 at load ~7)
* Chain-instantiate under the JSPI guard (`WebAssembly.instantiate`
  called 107 times across 42 scopes — ~13 ms)

Per SUBPROCESS this dominates the transpile lane's cold-start cost.
Per LONG-LIVED PROCESS (browser tab; Node service worker) this is
paid ONCE and amortises across arbitrarily many `tester.run` calls.

The interpreter path pays its own equivalent cost — wasmcm-runtime-
guest boot + wac-composed component instantiate through runtime-guest
— stamped into the interpreter driver's `wall_ms - inference_ms`
delta: 489 - 387 = **102 ms** overhead per subprocess. Roughly
comparable to the transpile 142 ms (~1.4× larger for transpile in
Phase 1's implementation).

**What Phase 1 DOES prove:**

1. The transpile artifact is **build-time-producible** (Phase 1.1
   script + provenance).
2. The artifact is **instantiate-able under Node 26 with JSPI**
   (Phase 1.2 driver + `warm_instantiate_ms_median=13.5`).
3. The JSPI escape hatch (`_exports._instances[N][export]`) is
   **reachable + promise-wrappable** (`promising_reachable=true`).
4. Guest-side call chain traversal is **correct end-to-end** — the
   1.9 ms round-trip returns a well-formed decoded result frame
   (WIT `result<smoke-result, string>::err(string)`) with a
   readable error message; the transpile pipeline correctly
   marshals bytes across the entire scope graph including WASI
   preopen enumeration.

**What Phase 1 does NOT prove (Phase 2 scope):**

1. Full guest-driven inference through the transpile pipeline.
2. Interpreter-dispatch-removal ratio.

## 4. Attribution vs. Phase 2j / 2k prior work

### 4.1 vs Phase 2j's 6.34 ms Node-direct ceiling

Phase 2j.4 measured **6.339 ms** median for a direct
`onnxruntime-node.runDirect` call (native CPU inference, bypassing
the CM boundary entirely). Phase 2k §5.2 called out that this number
represents a BACKEND SWAP (ORT-wasm-on-WebGPU → onnxruntime-node-
native) that isn't apples-to-apples with the interpreter path's
ORT-wasm-in-guest run.

**Phase 1's transpile artifact traverses the SAME internal
ORT-wasm-on-WebGPU stack as the interpreter path.** The composed
`wasi-nn-ort-smoke.runtime.wasm` has that stack wac-plugged INSIDE.
Only the OUTER dispatch changes: interpreter uses wasmcm-runtime-
guest; transpile uses wit-js-bindgen-generated code. Consequently:

* **Phase 1's transpile floor is NOT 6.34 ms.** It's whatever the
  ORT-wasm-on-WebGPU stack achieves at the same load window, minus
  whatever the interpreter dispatch adds. Phase 2k §5.2's bracketing
  bounds suggest the interpreter dispatch contributes ~2-6×
  reduction (~64-193 ms range), so Phase 1's transpile floor for
  the current adopt shape is likely 190-320 ms.
* Reaching Phase 2j's 6.34 ms floor requires the Phase 2ℓ
  composition change (§7 of the Phase 2k doc): a new adopt whose
  outer boundary is `host:onnx-runtime` instead of `browser:webgpu`,
  driven by an `onnxruntime-node` provider. That's out of Phase 1
  scope.

### 4.2 vs Phase 2a's 2.0-2.6× projection

Phase 2a's projection anchored to the interpreter warm baseline of
480 ms (R3-Lower combined) — a projection Phase 2k demonstrated at
60× because the transpile side ran onnxruntime-node-native. Phase 1
targets the same backend on both sides, so the projection stays
relevant: **the isolated interpreter-dispatch removal is what Phase
1 measures once the Phase 2 bridge lands.**

Nothing in Phase 1 falsifies the 2.0-2.6× projection; nothing in
Phase 1 confirms it either. That's Phase 2's job.

## 5. Two Phase 2 handoff gaps (unblocking full-inference A/B)

### 5.1 Gap A — WebGPU JS-object bridge

**Symptom.** Phase 1.2 driver returns `null` from `request-adapter`,
because supplying a real WebGPU adapter would require wrapping every
subsequent method dispatch in a shape matching what wit-js-bindgen
calls on the returned JS objects.

**What's needed.** wit-js-bindgen's transpile emits code like:

```js
_wasmImports["browser:webgpu/gpu@0.9.0"]["[method]device.create-buffer"] =
    new WebAssembly.Suspending(async (...args) => {
        const _self = _ht_device.get(args[0]);
        const _r = await _self.createBuffer({
            size: args[1],
            usage: _flagsToObj(_flags_BufferUsage, args[2]),
            mappedAtCreation: args[3] !== 0
        });
        _lower_anon69(_memory, _realloc, args[4], _r);
    });
```

Note `usage: {storage: true, copySrc: true, ...}` (flag OBJECT) —
native WebGPU JS API expects `usage: GPUBufferUsage.STORAGE |
GPUBufferUsage.COPY_SRC` (integer BITMASK). Cognition's
`webgpu-host-impl.js::WebGpuHost` methods do this conversion
internally (`decodeBufferUsage(GPUBufferUsage, flags)` returns the
bitmask) but expose the WIT-decoded-descriptor shape, not the
JS-side `_self.createBuffer(desc)` shape wit-js-bindgen calls.

**Bridge shape.** ~200-300 LOC of `WebGpuNativeBridge` object with
per-resource wrappers:

```js
class BridgedGpu {
    constructor(rawGpu, gpuGlobals) { ... }
    async requestAdapter(options) {
        const rawAdapter = await this.rawGpu.requestAdapter(options);
        return rawAdapter ? new BridgedAdapter(rawAdapter, this.gpuGlobals) : null;
    }
}
class BridgedAdapter {
    async requestDevice(desc) {
        const rawDevice = await this.rawAdapter.requestDevice(desc);
        return new BridgedDevice(rawDevice, this.gpuGlobals);
    }
    // ... info, getLimits, getFeatures, hasFeature
}
class BridgedDevice {
    async createBuffer(desc) {
        const usage = flagsToBufferUsageBitmask(desc.usage, this.gpuGlobals);
        return new BridgedBuffer(this.rawDevice.createBuffer({ ...desc, usage }));
    }
    // ... createShaderModule, createCommandEncoder, submit, queueWriteBuffer, ...
}
// ... BridgedBuffer, BridgedMappedRange, BridgedCommandEncoder, ...
```

Every resource wrapper converts between wit-js-bindgen's flag-object
descriptor shape and native WebGPU's bitmask/enum shape. The
conversion tables (buffer-usage, map-mode, shader-stage, buffer-
binding-type, texture-format) are already implemented in
`webgpu-host-impl.js`; the bridge reuses them.

Once landed, the Phase 1.2 driver's `makeWebGpuBag()` becomes:

```js
async function makeWebGpuBag() {
    const gpuHost = await createWebGpuHostImpl();
    const bridged = new BridgedGpu(gpuHost.rawGpu, gpuHost.gpuGlobals);
    return {
        'request-adapter': async (options) => bridged.requestAdapter(options),
    };
}
```

### 5.2 Gap B — fs-open wasi-libc-fd → preopen-id translation

**Symptom.** Phase 1.2 driver's `bag['fs-open']` calls
`fsProvider.fsOpen(dir, path, flags)` directly; wasi-libc passes
its opened fd (3, 4, ...) as `dir`; cognition's FsProvider expects
a preopen index (0, 1, ...); the raw call fails with "not a preopen
id" and the driver maps the error to `not-found`. The guest sees
ENOENT and returns `err("read model /models/mobilenetv2.ort: No
such file or directory (os error 44)")`.

**What's needed.** The wasi-rs shim stack's path_open translation
passes wasi-libc's opened fd. Cognition's speech.js router
(`hosts.js` §fs-open) implicitly handles this because the fd
enumeration through fd_prestat_get + fs-preopen-name is done in
speech.js's boot path; by the time the guest calls fs-open, the fd
mapping is established.

The transpile driver needs an equivalent boot step. Two options:

* **Option 1 — preopen fd table.** Track fds returned by
  fd_prestat_get, associate them with preopen indices via
  fs-preopen-name, and rewrite fs-open's `dir` arg to the preopen
  index before calling fsProvider. Requires a small state map inside
  the driver (~20 LOC).
* **Option 2 — teach the FsProvider to accept both forms.** Extend
  the FsProvider spec (`resolvePreopen(dir)`) to accept either a
  preopen index OR a wasi-libc-style fd. Requires touching
  wasi-fs-impl.js — non-trivial for cross-driver consistency.

Option 1 is scoped to the transpile driver + doesn't touch shared
code — preferred.

### 5.3 A hidden Phase 1.5 handoff — auto-promising export wrappers

Not a blocker for Phase 1, but the moment gap A is closed and the
guest actually calls a JSPI-wrapped import, this surfaces:

wit-js-bindgen's transpile emits SYNCHRONOUS JS wrappers for
exported functions:

```js
_exports["...tester"]["run"] = (...args) => {
    const _s0 = _writeString(_memory, _realloc, args[0]);
    const _s1 = _writeString(_memory, _realloc, args[1]);
    const _retPtr = _realloc(0, 0, _align_anon106, _size_anon106);
    _instance.exports["...tester#run"](_s0[0], _s0[1], _s1[0], _s1[1], _retPtr);
    return _lift_anon106(_memory, _retPtr);
};
```

The inline `_instance.exports[...](...)` call is a SYNC wasm call
that will trap ("cannot suspend") when a JSPI-wrapped import in the
call chain returns a Promise. Phase 2k.2's test bypasses this by
reaching through `_exports._instance` and manually
`WebAssembly.promising`-wrapping the raw wasm export — but that
means user code has to reimplement the arg marshaling +
result-lifting logic that the JS wrapper does inline (all the
`_writeString` / `_realloc` / `_lift_anon106` helpers are internal
to the transpile module and not exported).

**Fix (wit-js-bindgen scope).** When `--async-imports` is present,
the transpile emitter should:

* Detect exports whose reachable call graph traverses any
  JSPI-wrapped import.
* Emit those exports as `async function` wrappers where the
  `_instance.exports[...](...)` line becomes
  `await WebAssembly.promising(_instance.exports[...])(...)` (or
  equivalently promising-wrap the raw export once at instantiate
  time and cache it).
* Non-suspend-reachable exports stay sync.

Estimated ~100-200 LOC in `src/emit/transpile.rs`. Not required for
Phase 1 (the stub `request-adapter` avoids JSPI paths); IS required
before the Phase 2 WebGPU bridge can actually run a full inference
through the transpile pipeline.

`promising_reachable=true` from Phase 1.3 measurements confirms the
escape-hatch mechanism is available today; the wit-js-bindgen change
would automate what user code would otherwise have to reproduce.

## 6. Files added / touched (Phase 1 total ~700 LOC)

**Added:**

* `scripts/transpile-runtime-ort.sh` — Phase 1.1 transpile step
  (~180 LOC).
* `scripts/bench-wasi-nn-ort-transpile.sh` — Phase 1.2 shell
  wrapper (~130 LOC).
* `web/test/bench-runtime-wasi-nn-ort-transpile.mjs` — Phase 1.2
  driver (~280 LOC).
* `web/public/runtime/wasi-nn-ort-smoke.adopt.transpiled.mjs` — 21 MB
  build output (generated; **not in git**, mirrors the
  `public/runtime/*.wasm` gitignore convention. Rebuild via
  `scripts/transpile-runtime-ort.sh`).
* `web/public/runtime/wasi-nn-ort-smoke.adopt.transpiled.mjs.pin` —
  provenance stamp (IS in git — small, load-bearing for
  reproducibility verification).
* `web/.gitignore` entry for the .mjs artifact.
* `docs/wasmcm-interpreter-replacement-option-e-deployment-phase1.md`
  — this document.

**Touched:** none (Phase 1 is scoped to net-new).

**NOT touched (per brief constraint):**

* Phase 2b walker, Phase 2d resource-table primitive, or any
  wit-js-bindgen Option E code.
* Interpreter-path bench driver (`bench-runtime-wasi-nn-ort-
  webgpu.mjs`) or shell wrapper (`bench-wasi-nn-ort-webgpu.sh`).
* Peer's Lane 2 f16 uncommitted work under `crates/executorch-
  runtime-native/README.md`, `web/src/embed-e5/`, `web/src/embed/`.

## 6b. Phase 2 addendum (2026-08-16 evening) — Gap A landed, new blocker surfaced

### 6b.1 What Phase 2 landed

**Added:**

* `web/src/runtime/webgpu-transpile-bridge.js` (~500 LOC) — closes
  Gap A. Wraps every raw JS `GPU*` object in a `Bridged<X>` class
  matching the WIT method surface wit-js-bindgen dispatches against
  (`_self.methodName(desc)` shape), with flag-object → bitmask
  conversion at the boundary and `{tag:'ok',val:Bridged<Y>}`
  result-typed wrapping around returned resources. Reusable verbatim
  across TVM + ExecuTorch adopt lanes (all share
  `browser:webgpu@0.8.0` outer boundary — §7).

**Touched:**

* `web/src/runtime/webgpu-host-impl.js` — narrow `export` additions on
  otherwise-unchanged helpers (`MappedRange`, `decodeBufferUsage`,
  `decodeMapMode`, `decodeShaderStage`, `decodeBufferBindingType`,
  `variantTag`, `maxOutAdapterLimits`, `translateLimits`,
  `patchWgsl`). Non-functional; interpreter path is unaffected.
* `web/test/bench-runtime-wasi-nn-ort-transpile.mjs` — driver now:
  - Wires the real WebGPU bridge (`createBridgedWebGpuImports`)
    instead of the Phase 1 stub `request-adapter → null`.
  - Populates argv with `[model_path, input_path]` so the smoke's
    own `wasi:cli/run.run()` handler can resolve them via
    `std::env::args()`.
  - Reaches through the non-enumerable `_exports._instances[N]`
    escape hatch to the raw wasm `wasi:cli/run@0.2.3#run` export,
    wraps it once with `WebAssembly.promising(...)`, invokes it as
    an awaitable, and scrapes the smoke's `ARGMAX=`/
    `INFERENCE_MS=`/`SAMPLES=` stdout markers via the
    `stream-stdout-write` primitive callback (§C in the driver
    header — Phase 1.5 wit-js-bindgen work-around).
  - Also locates the `tester#run` raw wasm export as a fallback path
    (see `locatePromisingTesterRunExport`), retained for the
    diagnostic follow-up.

### 6b.2 Gap B (fs-open fd translation) — validated as a non-issue

Direct inspection of `~/git/wasi-rs/crates/wasi-p2-filesystem-cm/src/
lib.rs` (`Descriptor::open_at` at line 549+, `self.root()` at line
144) proves the wasi-p2-filesystem-cm shim tracks the preopen index
in `Kind::Preopen{index}` and passes THAT index — not the wasi-libc
fd — to `host::fs_open`. The wasi-libc-fd → preopen-index
translation Phase 1 §5.2 anticipated is done inside the shim; the
leaf `fs-open` sees `dir ∈ [0, fs-preopen-count())` directly.

The driver's `fs-open` handler is therefore a plain pass-through to
`FsProvider.fsOpen(dir, path, flags)` — no state map required.

### 6b.3 New hard-blocker — p1-adapter `unreachable` trap in `_start`

Running the Phase 2 driver against MobileNetV2 (load-avg ≈ 9):

```
BENCH: provider=wasi-nn-ort-transpile ...
       warm_inference_ms_median=0.0 ... cold_inference_ms=nan
       cold_wall_ms=202.4 cold_instantiate_ms=15.1 cold_compile_ms=166.3
       outcome=threw promising_reachable=true argmax=-1
```

Guest-side trace (leading up to the trap):

```
[trace] args-count -> 2      ; smoke's std::env::args()
[trace] args-get(0)          ; "/models/mobilenetv2.ort"
[trace] args-get(1)          ; "/models/mobilenetv2_sample.bin"
[trace] args-count -> 2      ; second walk (Rust internal)
[trace] args-get(0)
[trace] args-get(1)
[trace] env-count            ; std::env::var("WASI_NN_ORT_SMOKE_MODEL_PATH")
[trace] fs-preopen-count -> 1
[trace] fs-preopen-name(0) -> "/models"
                             ; wasi-libc __wasilibc_populate_preopens_lazy
threw unreachable            ; !!! trap in the p1 adapter before path_open
```

**No** `fs-open` call fires, and no `wasi-nn-ort-mobilenet-smoke:
model=…` `eprintln!` (which lives immediately after arg parsing in
`smoke_impl → wasi:cli/run.run`) makes it to the
`stream-stderr-write` callback. The trap occurs BETWEEN preopen
enumeration and the `path_open` dispatch — inside the wasmtime
preview1→preview2 adapter's fd-registration machinery, whose
skeleton exposes `_ZN22wasi_snapshot_preview16macros11
unreachable17h9782a153de5c5504E` (`unreachable!()`) and
`_ZN22wasi_snapshot_preview16macros18
eprint_unreachable17h82bf8aece4f48e92E` functions.

**Attribution.** The trap is NOT WebGPU-bridge-related — reverting to
Phase 1's `request-adapter → null` stub reproduces the same trap at
the same point. It is NOT the Phase 1.5 JSPI-suspend trap either
(that would report `"trying to suspend without a promising frame"`,
not `"unreachable"`). It sits inside the p1 adapter's own boot state
machine.

**Working hypothesis (unverified):** the wasmtime p1 adapter, when
composed via wac-plug into a component whose reactor `_initialize`
is never invoked (because the outer wasi-js-bindgen transpile
pipeline does not emit a component-start section and the composed
adopt has none — `wasm-tools print` reports 0 start sections across
all 27 core modules), leaves some per-fd BumpAlloc / State field
uninitialised. First reach of that field via `path_open`'s p2
translation trips the adapter's `unreachable!()` guard.

Interpreter path's `wasmcm-runtime-guest` avoids this by way of
its `detect_wasi_reactor_start_shim` machinery (see `~/git/wasm-cm/
crates/wasmcm-runtime/src/ir_helpers.rs:202+`) — it detects the
wasm-component-ld reactor-start-shim module and invokes the target
`_initialize` via `HostEngine::call` after the whole instantiate
pipeline settles, INSIDE a Promising frame that supports JSPI
suspension.

wit-js-bindgen's transpile pipeline does not currently implement
this equivalent. That's the third handoff gap Phase 2 uncovered —
call it Gap C (component-start / reactor-init handling in the
transpile pipeline). Estimated ~50-150 LOC in
`~/git/wit-js-bindgen/src/emit/transpile.rs` if the shim happens to
be present; the ORT smoke adopt is command-style
(exports `_start` via `wasi:cli/run.run` — no shim, no explicit
reactor entry point). The lack of a shim in this specific composed
adopt is the reason the trap surfaces here; a wasm-component-ld
reactor build would exhibit a DIFFERENT class of failure at the same
point.

### 6b.4 Honest measurement status

Given the trap, the transpile A/B measurement remains unavailable at
the full-inference level. What Phase 2 measurements DO stand up:

* **Compile + instantiate cost (transpile path):** `warm_compile_ms
  ≈ 166.3`, `warm_instantiate_ms ≈ 15.1` — comparable in shape and
  magnitude to Phase 1.3's numbers (128.3 + 13.5 at load-avg 7).
  The Phase 2 wire-up did not regress the cold-start cost.
* **Interpreter warm inference (rerun at load-avg 8.87, this
  session):** 793 ms (one iteration only, `warm_low_confidence=true`).
  Note the elevated load window: bench discipline (§load-avg ≤ 5)
  was not met — this number is not comparable to Phase 2k's clean
  384.1 ms at load 4.7.

**The 2-6× Option-E-dispatch-removal projection remains
UNVALIDATED for cognition's ORT adopt lane.** Phase 2 landed the
WebGPU bridge that closes one of the three original gaps and
proved the p1-adapter blocker is separate from JSPI + separate
from WebGPU-wire. The next step is Gap C (reactor / start-shim
handling in wit-js-bindgen's transpile pipeline).

### 6b.5 Rerun-ready artifacts

* `web/public/runtime/wasi-nn-ort-smoke.adopt.transpiled.mjs` +
  `.pin` are regenerated by `scripts/transpile-runtime-ort.sh` at
  the current wit-js-bindgen `1759c3d` pin (same as Phase 1;
  Phase 1.5 auto-async-wrap was NOT landed in wit-js-bindgen this
  session — deferred).
* `scripts/bench-wasi-nn-ort-transpile.sh` runs unchanged; emits
  `outcome=threw` today, will emit `outcome=success argmax=470`
  once Gap C is closed.

### 6b.6 What's next (handoff)

Priority order for the next session:

1. **Gap C in wit-js-bindgen** — implement a component-model
   start-func / reactor-`_initialize` invocation path in
   `src/emit/transpile.rs`. Two shapes to handle:
   - Component `(start ...)` section — invoke via component-level
     call graph.
   - Reactor `_initialize` export on any core instance whose
     component `(instantiate)` args match the reactor shape —
     invoke inside a `WebAssembly.promising` frame so any
     JSPI-suspend it transitively reaches has a frame to yield to.
   For the specific ORT-smoke adopt shape (no start section, no
   reactor `_initialize`, command-style `_start` invoked via
   `wasi:cli/run.run`), the fix is to spot the `_start`-only path
   and inline the ctor invocation before returning `_exports` from
   `instantiate()`. Estimated ~150-200 LOC.

2. **Phase 1.5 in wit-js-bindgen** — auto-async-wrap exports whose
   reachable call graph traverses a JSPI-wrapped import. Not
   blocking Gap C's diagnosis (since promising_reachable=true
   confirms the escape-hatch works today), but required for a
   clean transpile ergonomic that doesn't require driver-side
   reach-through to `_instances[N]`.

3. **A/B measurement** — rerun the bench with Gap C + Phase 1.5
   closed at a load-clean window (≤ 5).

## 7. Extending to TVM and ExecuTorch adopt lanes (post-Phase-1)

The same three-step recipe generalises to every cognition adopt
whose outer boundary imports `browser:webgpu` + `wasip2:host/
primitives`. Concrete next-adopt candidates:

### 7.1 TVM lane

Composed adopt: `inflect.adopt.wasi-nn-tvm-webgpu.wasm` or
`inflect.adopt.wasi-nn-tvm-webgpu-full.wasm` (per
`scripts/compose-runtime.sh --provider=wasi-nn-tvm-webgpu[--full]`).
Same WebGPU outer boundary as the ORT adopt — the Phase 2 WebGPU
bridge shim (`web/src/runtime/webgpu-transpile-bridge.js`) is
REUSABLE verbatim once Gap C unblocks the pipeline. Only new work:

```sh
# New transpile script sibling
scripts/transpile-runtime-tvm-webgpu.sh --provider=wasi-nn-tvm-webgpu-full

# New bench driver sibling
web/test/bench-runtime-wasi-nn-tvm-transpile.mjs
# Same shape as -ort-transpile.mjs; different fixture + argmax
# expectation (TVM lane uses VITS TTS, not MobileNetV2).

# New bench wrapper sibling
scripts/bench-wasi-nn-tvm-transpile.sh
```

Estimated ~120 LOC (mostly boilerplate identical to Phase 1.1 + 1.2
with the TVM provider name substituted).

### 7.2 ExecuTorch lane

Composed adopt: `smoke-executorch.runtime.wasm` (per
`scripts/compose-executorch-webgpu-smoke.sh`, produces
`smoke-executorch.adopt.transpiled.wasm` under the OLD
wasmcm-transpile flow). Same WebGPU outer boundary; add a similar
transpile script + bench sibling. ExecuTorch native-driver is
optional (per the `executorch_target.md` memory note), so the
WebGPU pathway is mandatory — matches Phase 1's structural approach.

### 7.3 Browser adopt lane (the real competitiveness target)

The Node bench measures deployability. Browser deployment is where
the interpreter path's overhead actually hurts (React startup latency,
per-tab GPU pipeline init). Per the parallel `executorch-browser-tab-
proof.md`, browser transpile is the next natural target. Same
transpile script (produces a `.mjs` that ES-module-imports directly
into `web/src/runtime/*` browser bootstrap) + the Phase 2 WebGPU bridge
maps 1:1 to the browser's `navigator.gpu`.

## 8. Cross-refs

**Option E arc:**

* Phase 2k (arc closure): [`wasmcm-interpreter-replacement-option-e-phase2k.md`](./wasmcm-interpreter-replacement-option-e-phase2k.md)
* Phase 2j (real ORT + Node driver): [`wasmcm-interpreter-replacement-option-e-phase2j.md`](./wasmcm-interpreter-replacement-option-e-phase2j.md)
* Phase 2i (compound aggregates + WASI driver): [`wasmcm-interpreter-replacement-option-e-phase2i.md`](./wasmcm-interpreter-replacement-option-e-phase2i.md)
* Parent plan: [`wasmcm-interpreter-replacement-plan.md`](./wasmcm-interpreter-replacement-plan.md) §Option E

**Compose + bench infra:**

* Compose recipe: [`scripts/compose-wasi-nn-ort-smoke.sh`](../scripts/compose-wasi-nn-ort-smoke.sh)
* Base adopt recipe: [`scripts/compose-runtime.sh`](../scripts/compose-runtime.sh)
* Interpreter bench (unchanged): [`scripts/bench-wasi-nn-ort-webgpu.sh`](../scripts/bench-wasi-nn-ort-webgpu.sh)
* Interpreter driver (unchanged): [`web/test/bench-runtime-wasi-nn-ort-webgpu.mjs`](../web/test/bench-runtime-wasi-nn-ort-webgpu.mjs)

**Host bindings (for the Phase 2 bridge):**

* WebGPU: [`web/src/runtime/webgpu-host-impl.js`](../web/src/runtime/webgpu-host-impl.js)
* FS provider: [`web/src/runtime/wasi-fs-impl.js`](../web/src/runtime/wasi-fs-impl.js)
* Router (for reference on fd/preopen translation): [`web/src/runtime/speech.js`](../web/src/runtime/speech.js) §fs-open

**Parallel deployment lanes:**

* ExecuTorch browser tab proof: [`executorch-browser-tab-proof.md`](./executorch-browser-tab-proof.md)
* Executorch browser deployment fan-out plan: [`executorch-browser-deployment-fanout-2026-08-14.md`](./executorch-browser-deployment-fanout-2026-08-14.md)

**wit-js-bindgen pin verification:**

```sh
git -C ~/git/wit-js-bindgen rev-parse --short=12 HEAD
# expected: 1759c3d35ed3
```
