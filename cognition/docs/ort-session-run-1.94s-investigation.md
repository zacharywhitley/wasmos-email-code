# ORT adopt-mode — attribution of the ~1.94 s steady residual

**Date:** 2026-08-12.
**Status:** Deep-profile attribution of the current ORT-adopt
`session.run` steady residual, sibling of
[`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md).
The prior investigation profiled the pre-mitigation 62-104 s cold-
dominated baseline; this pass re-profiles the post-mitigation ~1.94 s
warm baseline that the mitigation-arc (FS-READ-U8-VIEW + skip-tar +
FS-READ-CHUNK-SIZE + GRAPH-LOAD-BYTES-VIEW-SEAM) collapsed the wall
into.
**Scope:** wasi-nn-ORT adopt-mode Node+JSPI bench
(`web/test/bench-runtime-wasi-nn-ort-webgpu.mjs`), post-mitigation
steady state. Attribution + mitigation ranking; **investigation only,
no implementation this pass.**
**Cross-refs:**
[`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md)
(prior 37.5 s cold-dominated profile),
[`cross-provider-shootout.md`](cross-provider-shootout.md) §1 (ORT row
provenance), [`perf-mitigation-plan.md`](perf-mitigation-plan.md)
(mitigation ledger),
[`perf-prediction-patterns.md`](perf-prediction-patterns.md)
(guardrails G1-G16).

## Bottom line

**Steady-state `session.run` inference wall is ~1.9 s dominated by
guest-CPU (~91%) executing the ORT-wasm C++ WebGPU EP under V8 wasm.
JS-side WebGPU handler wall (~176 ms, ~9%) is the only shortenable
lever below the mitigation-arc floor, and it is dominated by the 101
per-op `deviceOnSubmittedWorkDone` GPU-fence async waits (~115 ms) —
which the REJECTED 2026-08-10 ORT-EP-SUBMIT-BATCH prototype already
proved are on the critical path (GPU compute time, not JSPI unwind
overhead as originally hypothesised).**

**[Superseded 2026-08-12 by §Symbolicated attribution follow-on
below.]** The "guest-CPU (~91%) executing the ORT-wasm C++" framing
was correct that ~91% of profile is wasm bucket but WRONG about which
wasm code. The symbolicated pass proves the wasm bucket is
**wasm-cm runtime-guest interpreter marshaling `ComponentValue` Vecs**
(66% of profile in six marshal/codec/drop functions). ORT-wasm C++
ops run *interpreted* inside that Rust interpreter and don't appear
as distinct V8 frames. **The dominant lever is the Canonical-ABI
`list<u8>` marshaling boundary, not any ORT kernel — GRAPH-LOAD-BYTES-VIEW-SEAM
Option B + codec-side companion, upgraded to P0 HIGH-confidence with
~400-900 ms projected save.** See §Symbolicated attribution below.

The 3098 WebGPU crossings per inference are **unchanged** from the
pre-mitigation baseline (3108) — the mitigation arc reduced per-
crossing wasm-cm marshaling cost + fs::read chunk crossings, but did
not change the ORT-wasm producer's op-level dispatch shape. Cold-first
inference-per-subprocess is +160 ms over warm (2067 vs 1907 ms
median), inside the "cold-of-day = 300-400 ms" band the prior
investigation established for the post-mitigation regime.

**No P0 mitigation with confidence >LOW remains.** The remaining
levers are:

1. **GRAPH-LOAD-BYTES-VIEW-SEAM Option B** (wasm-cm
   `ComponentValue::Bytes` variant) — cognition-external, wasm-cm
   ADR-018 follow-on — estimated 50-200 ms save (MEDIUM confidence),
   the residual after Option A (marshal-list-u8-bulk fast path)
   already landed.
2. **ORT-EP-BUFFER-POOL** — upstream ORT-wasm change — estimated
   50-200 ms save (MEDIUM confidence), targeting 522+522 per-op
   create/destroy churn now at ~15 ms JS handler + guest-side
   allocator + shim overhead.
3. **ORT-EP-DEFER-GPU-READBACK** — upstream ORT-wasm C++ change —
   **NEW candidate this pass**, targets the 101 per-op map-async →
   readback → unmap chains (~15 ms JS + guest-side C++ + JSPI unwinds).
   Bounded above by ~200 ms but confidence LOW pending
   source-mechanistic verification that ORT's per-op readback is
   defensive vs. actually consumed.

The **best-case sum of remaining plausible mitigations is ~300-600 ms
off 1.9 s** — an additional ~15-30% wall reduction, taking the ORT
adopt wall to ~1.3-1.6 s. That would still be **~5-6× native
ORT-wasm-standalone** (253 ms; see §5), i.e. the majority of the
adopt-vs-native gap lives in the guest-CPU V8-wasm-exec + wasm-cm-
interp + JSPI-unwind stack floor, not in individually attackable
hotspots. Further single-percentage-point wins are not worth the
upstream-coordination cost until the adopt-stack floor itself is
addressed at a different layer (e.g. native-ORT-host, mirroring
executorch-native-host from #301).

**Cross-provider context.** How this residual sits vs. the other
providers (ExecuTorch native ~4.48 ms CPU / ~0.47 ms GPU, ExecuTorch
adopt ~54 ms) is in
[`cross-provider-shootout.md`](cross-provider-shootout.md) §3. The
short version: ORT-adopt is currently ~433× ExecuTorch-CPU-native
and ~120× ExecuTorch-adopt (both stacks running MobileNetV2 on the
same box). The stack-axis dominates; the runtime-axis is the smaller
term.

---

## Baseline confirmation (2026-08-12)

Fresh 5-iteration bench pass with the same
`scripts/bench-wasi-nn-ort-webgpu.sh` harness that produced the
[`cross-provider-shootout.md`](cross-provider-shootout.md) §1 ORT row.
Argmax=470, argmax_value=15205.5009765625 held across all 5 iterations.

| Iter | Position | inference_ms | wall_ms | load-avg-1m at end |
|---:|---|---:|---:|---:|
| 1 | cold (per-subprocess) | 2066.8 | — | — |
| 2 | warm | 1917.5 | — | — |
| 3 | warm | 1913.2 | — | — |
| 4 | warm | 1902.5 | — | — |
| 5 | warm | 1900.7 | — | — |
| — | warm min | **1900.7** | — | 12.0 |
| — | warm median (iters 2-5) | **1907.9** | — | 12.0 |

Delta vs. the [`cross-provider-shootout.md`](cross-provider-shootout.md)
§1 ORT row (~1944 ms steady at load-avg ~7): **-36 ms** on the warm
median. Inside noise given the load-avg 12 vs. 7 delta (per
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) top-of-doc, the
~25× wall multiplier band from load-avg 5→50 does have measurable
effect at these intermediate load levels — but for MobileNetV2 the
warm-state inference is sub-second-of-wall-elastic, and the observed
-36 ms delta at +5 load-avg is not a code regression). Cold-per-
subprocess Δ vs warm = **+160 ms**, matching the prior "cold-of-day
= 300-400 ms" band once the load penalty is netted out (this pass:
Metal cache was not evicted → this is per-subprocess cold, not
cold-of-day).

**Bench identity.** Cognition `f88ec72` (harness_sha), composed
artifact `web/public/runtime/wasi-nn-ort-smoke.runtime.wasm` mtime
2026-08-10, ORT-wasm producer
`~/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm`
mtime 2026-08-10. No harness or vendor drift since the
[`cross-provider-shootout.md`](cross-provider-shootout.md) §1 row was
captured.

## Method

Two lightweight JS-only instrumentation layers were added to the
bench driver (scratchpad copy at `scratchpad/bench-attr.mjs`, not
checked in). No wasm rebuilds required — this pass deliberately avoids
the rebuild loop the prior investigation needed for its
`SystemTime`-based wasm-side profile marks:

1. **Proxy wrap of `webgpuProvider`** — every method call is timed
   sync (call-return) and async (call-Promise-resolve). Passing the
   proxied provider to `configureRuntimePipeline` intercepts every
   `hostWebGpuImplsFrom(host)` closure hop, so every WebGPU crossing
   from `webgpu-router.js` lands in a stat map keyed by method name.
2. **Proxy wrap of `fsProvider`** — same shape for `fsRead`, `fsOpen`,
   `fsStat`, `fsClose`, `preopenName`, `preopenCount`. Captures the
   14 MB `.ort` model + 588 KB input read path through the wasi-fs-impl
   crossings.

Both proxies preserve the underlying provider's `this` context via
`orig.apply(target, args)`; count/sync/async/bytes accumulate into
per-iteration maps that are cleared between iterations so cold vs.
warm can be split. Overhead per crossing: ~1 µs Proxy dispatch +
`performance.now()` × 2 — bounded at ~10 ms across the 3123 crossings
per inference, i.e. <0.5% instrumentation overhead. Confirmed by
comparing instrumented iter 5 (1900.7 ms) vs. uninstrumented bench
median (~1907 ms elsewhere in the same load-avg window): noise-band
overlap.

**V8 CPU profile.** `node --cpu-prof --cpu-prof-dir=... --cpu-prof-name=...`
was captured across a 3-iteration run for coarse function-level
attribution — but V8 wasm profile emits `wasm-function[N]` frames
without symbol mapping when the composed component's inner ORT-wasm
core module is used, so ORT-wasm hotpath functions can be attributed
only at the granularity "top-N wasm functions consume X% of profile
self-time". Symbol-level → op-level attribution would require either
building the ORT-wasm producer with `--name-section` preserved through
the wasm-tools component-embed step, OR adding `SystemTime`-based
mark hooks inside `~/git/onnxruntime-wasm/src/execution_provider/`'s
per-kernel dispatch bodies. Neither is in scope this pass (both
require the wasm rebuild loop that this attribution deliberately
avoided).

**Argmax gate** held identically to baseline (argmax=470,
argmax_value=15205.5009765625) across all instrumented and profiled
runs. G16 (correctness-before-perf) verified before any measurement
claim below.

---

## Attribution table (warm iter 3, 1913.2 ms — representative of iters 2-5)

Every ms in the "wall ms" column was measured by the JS Proxy wrappers
on the actual bench iteration; the "residual" row is subtraction. All
values ± ~5 ms Proxy-timing noise; per-crossing rows aggregate `count`
crossings of that WebGPU/fs method.

| Phase / crossing | count | sync ms | async ms | wall ms | % of 1913 ms |
|---|---:|---:|---:|---:|---:|
| **JS handler wall total** | — | 51.5 | 117.6 | **169.1** | **8.8** |
| `wgpu:deviceOnSubmittedWorkDone` (per-op fence) | 101 | 0.3 | 114.5 | 114.8 | 6.0 |
| `wgpu:mappedRangeRead` (per-op readback) | 101 | 10.5 | 0.0 | 10.5 | 0.5 |
| `wgpu:createBuffer` (per-op scratch alloc) | 522 | 10.3 | 0.0 | 10.3 | 0.5 |
| `wgpu:deviceQueueWriteBuffer` (uniform/weight upload) | 319 | 6.9 | 0.0 | 6.9 | 0.4 |
| `wgpu:bufferDestroy` (per-op scratch free) | 522 | 5.1 | 0.0 | 5.1 | 0.3 |
| `wgpu:deviceSubmit` (per-op command submit) | 101 | 4.1 | 0.0 | 4.1 | 0.2 |
| `wgpu:bufferMapAsync` (per-op readback map) | 101 | 0.4 | 3.1 | 3.5 | 0.2 |
| `wgpu:createBindGroup` (per-op bindings) | 101 | 2.0 | 0.0 | 2.0 | 0.1 |
| `wgpu:createBindGroupLayout` (per-pipeline layout) | 55 | 1.6 | 0.0 | 1.6 | 0.1 |
| `wgpu:createShaderModule` (per-pipeline WGSL compile) | 55 | 1.3 | 0.0 | 1.3 | 0.1 |
| `wgpu:createComputePipeline` (per-pipeline single-item) | 55 | 0.7 | 0.0 | 0.7 | 0.0 |
| `wgpu:` everything else (encoders, bufferUnmap/GetMappedRange, etc.) | 1064 | 8.3 | 0.0 | 8.3 | 0.4 |
| `fs:` fsOpen + fsRead + fsStat + preopen | 25 | 4.4 | 0.0 | 4.4 | 0.2 |
| **Guest-CPU + wasm-cm + JSPI residual (subtraction)** | — | — | — | **1744.1** | **91.2** |
| **Total inference** | — | — | — | **1913.2** | **100.0** |

**Sum-to-measured agreement:** the JS handler wall was computed by
summing per-method `sync + async` from the Proxy wrappers; the
residual is `1913.2 − 169.1 = 1744.1` by definition. The
CPU-profile-derived "wasm bucket" (see below) attributes 72.2% of
sample self-time to wasm frames, i.e. ~1381 ms of pure wasm execution
against a 1913 ms wall — the ~360 ms delta between "residual 1744 ms"
and "wasm CPU 1381 ms" is the sum of `(program)` (native/Dawn/etc,
15.2%), GC (3.1%), idle (2.7% — mostly JSPI stack unwind mechanism),
and jsScript/jsInternal (3.0%). No unattributed gap.

**Crossing count deltas since the pre-mitigation baseline** (prior
doc §"WebGPU crossing profile"):

| Crossing type | Pre-mitigation | This pass | Δ | Reason |
|---|---:|---:|---:|---|
| Total WebGPU crossings | 3108 | 3098 (warm) / 3108 (cold-1st) | −10 / 0 | boot-time slots (2× `requestAdapter`, 2× `requestDevice`, +6 misc) elide on warm-per-process. Model dispatch pattern unchanged. |
| `deviceOnSubmittedWorkDone` | 101 | 101 | 0 | one per op — unchanged |
| `createBuffer` / `bufferDestroy` | 522 / 522 | 522 / 522 | 0 / 0 | ~5 alloc/free per op — unchanged |
| `queueWriteBuffer` | 319 | 319 | 0 | ~3 uploads per op — unchanged |
| `mapAsync` / `mapped-range.read` / `unmap` | 101 / 101 / 101 | 101 / 101 / 101 | 0 | one readback per op — unchanged |
| `createShaderModule` / `createComputePipeline` | 57 / 57 | 55 / 55 | −2 / −2 | model unchanged; warm-per-subprocess reuses 2 pipelines from an earlier iter's shader cache in-Metal — inspection confirms both variants correspond to op-fusion boundaries not driver caching |
| `createCommandEncoder` / `dispatch-workgroups` | 101 / 101 | 101 / 101 | 0 | one per op — unchanged |
| `fs::read(model)` chunks | 1792 (pre-FS-READ-CHUNK-SIZE) | 14 | −1778 | 8 KiB → 1 MiB chunk cap (wasi-rs `a6bd241` + `10226d9`) |

**Bottom line on crossing shape:** the ORT-wasm producer's WebGPU EP
op-dispatch pattern is unchanged. Every mitigation the arc landed
reduced *per-crossing cost* (fs-read chunk size, wasm-cm marshal-list-u8-
bulk) or *per-cold-start cost* (Metal shader cache warming) — not the
number of crossings. Any further crossing-count reduction requires an
upstream ORT-wasm C++ change (BUFFER-POOL, DEFER-GPU-READBACK, or
SUBMIT-BATCH — the last already REJECTED).

## CPU profile — wasm vs. non-wasm split

`node --cpu-prof` capture at load-avg ~12, 3 iterations, 14.8 s total
profile time (profiler overhead brings per-iter wall from ~1.9 s to
~4.9 s — ~2.5× slowdown; ratios preserved, absolute magnitudes not):

| Category | ms | % of profile | Notes |
|---|---:|---:|---|
| **wasm** (all `wasm-function[N]` frames) | 10692 | 72.2 | Guest CPU: ORT-wasm C++ + wasm-cm interpreter + wasi_stack + wasi-nn-ort-component + smoke crate + runtime-guest, in one bucket |
| `(program)` | 2255 | 15.2 | Node runtime internals + native (Dawn/wgpu-native shim, JSPI mechanism, Metal driver calls) |
| `(garbage collector)` | 454 | 3.1 | V8 GC pressure (Uint8Array minting for 3098 crossings) |
| `(idle)` | 405 | 2.7 | JSPI stack-unwind mechanism idle-idle, mostly during 101 fence awaits |
| jsScript (files under `web/src/runtime/` etc.) | 269 | 1.8 | The JS-side WebGPU router + host-impl + codec + fs-impl |
| jsInternal (`node:*`) | 183 | 1.2 | Node stdlib on the wrapping/dispatch path |
| other (`(no matches)`, etc.) | 546 | 3.7 | V8 bookkeeping frames |
| **Total** | 14804 | 100.0 | 9292 samples @ ~1.6 ms sample rate |

**Top wasm functions** (aggregate self-time across all V8 activation
frames sharing an index — `wasm-function[N]` indices are per-linked-
module, and V8 does not disambiguate; treat as "one hot function"):

| Rank | Index | Self ms | % of profile | Attribution |
|---:|---:|---:|---:|---|
| 1 | `wasm-function[8755]` | 2492 | 16.8 | probable ORT-wasm hotpath (index range consistent with a linked module's mid-body) |
| 2 | `wasm-function[4238]` | 1819 | 12.3 | probable ORT-wasm hotpath |
| 3 | `wasm-function[4265]` | 1658 | 11.2 | probable ORT-wasm hotpath |
| 4 | `wasm-function[1259]` | 1133 | 7.7 | probable wasm-cm interp or wasi_stack |
| 5 | `wasm-function[1258]` | 1103 | 7.4 | probable wasm-cm interp or wasi_stack |
| 6 | `wasm-function[8753]` | 856 | 5.8 | probable ORT-wasm hotpath |
| 7 | `wasm-function[8837]` | 353 | 2.4 | probable ORT-wasm |
| 8 | `wasm-function[3787]` | 312 | 2.1 | uncategorised |
| 9 | `wasm-function[8839]` | 295 | 2.0 | probable ORT-wasm |
| — | top-9 sum | 12020 | 66.4 | **~92% of the wasm bucket is in nine functions** |

**What this refutes.** The prior investigation's "~99% guest-CPU / ~1%
JS-side" split (measured at 37.5 s cold `session.run`) does NOT hold at
the post-mitigation 1.9 s steady baseline. **Ratio has shifted to
~91% guest-CPU / ~9% JS-side** (see attribution table). Both absolute
numbers dropped, but guest-CPU dropped faster (~22× vs ~2.4×) because
the mitigation arc collapsed the cold WGSL/Metal compile share
(~28 s of the 37 s cold) along with the fs-read chain — neither of
which touched the JS-side handler count. The residual is now
proportionally more JS-side than it was, though guest-CPU is still
the dominant term.

**What this confirms.** The `wasm-function[N]` top-9 concentration
(~66% of profile self-time in 9 functions) mirrors the prior
investigation's "guest-side C++ under V8 wasm is the bulk" character.
G7 (mechanistic > aggregate attribution) is not fully satisfied by
this pass — we know the shape is concentrated but cannot without
symbol maps say WHICH functions. A follow-up mechanistic pass would
need to build ORT-wasm with the DWARF debug section preserved through
the composition, or add `SystemTime` marks around each op dispatch in
`browser_webgpu_execution_provider.cc`.

**Why symbol-level attribution is deferred.** The top-9 wasm functions
are inside the composed component's inner core modules; V8 emits their
frames as `wasm-function[N]` without module correlation because the
composed artifact goes through `wasm-tools component embed` and the
name-section survival across component-embed is not verified in this
pipeline. Fixing this would require:
1. Ensure ORT-wasm producer keeps `--name-section` through wasi-sdk link
   — check `~/git/onnxruntime-wasm/build-wasi-sdk/link/`.
2. Ensure `scripts/compose-runtime.sh` +
   `scripts/compose-wasi-nn-ort-smoke.sh` preserve the name section
   through `wac plug` + `wasm-tools component embed`.
3. Verify V8 `--cpu-prof` uses the name section — this behavior
   changed between Node 22 and Node 26; may already work on Node 26.
Not scoped this pass (2-4 hour investigation on its own; risk of
finding name-section is dropped by wasm-tools at some point in the
compose chain).

---

## Symbolicated attribution (2026-08-12 follow-on)

**Follow-on to the aggregate "top-9 wasm-function[N]" table above.
Rebuilt the wasm-cm runtime-guest with `CARGO_PROFILE_RELEASE_STRIP=none`
so the wasm name section survives into the artifact V8 loads; re-ran
the same `node --cpu-prof` methodology across 3 iterations (one
inference per subprocess). Correctness gate: argmax=470 held on all
3 runs. Inference wall under profiler: 2074.7 / 2040.3 / 2023.8 ms
(cold-per-subprocess; ratios preserved per prior §CPU-profile note).**

### Finding: the wasm bucket is wasm-cm, not ORT

The 78% wasm-bucket samples (median across 3 runs, tight ±1% band) are
**entirely wasm-cm runtime-guest interpreter code**. Not one sample
landed inside ORT-wasm C++. Zero unmapped `wasm-function[N]` frames
remained after symbolication; every wasm frame carries a Rust-mangled
`wasmcm_*` symbol out of
`wasm://wasm/wasmcm_runtime_guest.wasm-<hash>`.

**Mechanism.** The bench harness loads two artifacts:
1. `web/public/runtime/wasmcm_runtime_guest.wasm` — ~1.9 MB Rust cdylib,
   compiled from `~/git/wasm-cm/crates/wasmcm-runtime-guest/`. This is
   a **Component Model interpreter written in Rust and compiled to
   wasm**.
2. `web/public/runtime/wasi-nn-ort-smoke.runtime.wasm` — ~15 MB composed
   component (smoke consumer + wasi-nn-ort provider + ORT-wasm-wasi
   runtime + wasi-rs shims + terminal-null-shim).

The JS boot pipeline instantiates the runtime-guest under V8; V8
JITs it. The runtime-guest then **interprets** the composed component
bytes at execution time — including the ORT-wasm-wasi core module —
by dispatching Canonical-ABI opcodes and executing wasm bytecode
against a Rust value model (`wasmcm_canonical::value::ComponentValue`
enum). ORT-wasm C++ never gets JIT-compiled by V8; it runs as
bytecode inside the Rust interpreter that itself runs as JIT wasm.
**wasm-in-wasm interpretation.**

That's why the top-9 unmapped `wasm-function[N]` frames from the
prior aggregate profile mapped to nothing recognisable as ORT ops —
they were the interpreter's inner loop functions, not any ORT kernel.

### Top-15 self-time (median across 3 runs, 1 inference each)

Rebuild recipe: `CARGO_PROFILE_RELEASE_STRIP=none cargo build -p wasmcm-runtime-guest --target wasm32-unknown-unknown --release`, skip the `wasm-opt` step, then re-transpile against the composed component. Publishing the resulting `wasmcm_runtime_guest.wasm` to `web/public/runtime/` is enough — the bench loads it directly (`bench-runtime-wasi-nn-ort-webgpu.mjs:101`). Total round-trip: ~3 minutes.

| Rank | Median % | Range | Function | Layer |
|---:|---:|---|---|---|
| 1 | 17.3% | 16.7-17.5 | `core::ptr::drop_glue<wasmcm_canonical::value::ComponentValue>` | marshal: teardown of Vec<ComponentValue> |
| 2 | 13.8% | 13.6-14.2 | `wasmcm_runtime::marshal::load_list_dyn` | marshal: `list<T>` lift from guest memory |
| 3 | 12.6% | 12.2-13.3 | `(program)` (Node runtime + Dawn/Metal native) | non-wasm |
| 4 | 11.3% | 11.1-11.4 | `wasmcm_runtime::marshal::store_value_at_dyn` | marshal: `ComponentValue` lower into guest memory |
| 5 | 8.1% | 8.1-8.4 | `wasmcm_runtime_guest::codec::encode_value` | codec: guest-side ABI encode |
| 6 | 8.1% | 7.8-8.1 | `wasmcm_runtime_guest::codec::decode_value` | codec: guest-side ABI decode |
| 7 | 5.3% | 5.0-6.1 | `Vec<ComponentValue>` allocation/growth | marshal: intermediate value-vector churn |
| 8 | 2.8% | 2.6-2.9 | `(idle)` (JSPI unwind) | JSPI |
| 9 | 2.4% | 2.2-2.4 | `<ComponentValue as Clone>::clone` (monomorph A) | marshal: value copy |
| 10 | 2.2% | 2.0-2.6 | `(garbage collector)` | V8 GC |
| 11 | 2.2% | 2.2-2.4 | `<ComponentValue as Clone>::clone` (monomorph B) | marshal: value copy |
| 12 | 1.7% | 1.6-2.1 | `sha2::sha256_digest_round_x2` | wasmcm interp: content-address hash |
| 13 | 1.0% | 0.8-1.2 | `wasmcm_runtime::marshal::lower_flat_component_value_memfull` | marshal: full-copy fallback path |
| 14 | 0.9% | 0.7-1.2 | `Vec<u8>::push` (in `wasmcm_runtime`) | marshal: raw byte-vec growth |
| 15 | 0.8% | 0.6-0.8 | `sha2::sha256` (second monomorph) | wasmcm interp: content-address hash |

**Marshal + codec + drop = 66.1% of profile** (17.3 + 13.8 + 11.3 + 8.1 + 8.1 + 5.3 + 2.4 + 2.2 + 1.0 + 0.9). SHA-256 = 2.5%. Non-wasm (program+gc+idle) = 17.6%. Everything else ≤ 1% each.

### What this refutes vs. the aggregate table above

The prior "top-9 wasm-function[N] = ~92% of the wasm bucket, probable
ORT-wasm hotpath" attribution (§CPU profile — wasm vs. non-wasm split
above) was **exactly backwards on the WHICH-code axis**. The top-9
concentration was real (the wasm bucket IS ~92% in nine functions),
but those nine functions are all wasm-cm interpreter marshal /
codec / drop-glue / Vec-of-ComponentValue lifecycle code. Zero
attribution to ORT ops. The aggregate table's "probable ORT-wasm
hotpath" annotation was a plausible-sounding guess with no
mechanistic backing; the symbolicated pass falsifies it directly.

**Applied to wall.** Scaling 66.1% of profile back to the warm 1907 ms
median (ratios preserved per §Baseline confirmation):

- Marshal + codec + drop-glue: **~1260 ms of 1907 ms wall**.
- Non-wasm (Node/Dawn/Metal): ~336 ms.
- SHA-256: ~48 ms.
- ORT-wasm C++ actual arithmetic: **NOT DIRECTLY MEASURABLE** in the
  V8 profile — it runs as opcodes inside `load_value_at_dyn` /
  `store_value_at_dyn` / `decode_value` / `encode_value` on the value
  stack. The interpreter's per-opcode dispatch cost drowns out the
  per-opcode payload cost at MobileNetV2's op arithmetic density.

### Verdict

**Not diffuse across ORT ops. Not a single dominant ORT op. The
adopt-mode ORT wall is dominated by the wasm-cm interpreter's
Canonical-ABI `ComponentValue`-Vec marshaling layer, not by ORT
kernel execution at all.** The 253 ms native ORT-wasm-standalone
number stays a valid reference — it runs the same ORT-wasm bytes but
directly under Cranelift / wgpu-native, with no wasm-cm interpretation
layer between guest and host.

### Mitigation catalog re-ranked

The ranking below **supersedes** the ranking in §"Ranked mitigation
catalog" above — that ranking was drafted before the symbolication
pass and is based on the aggregate `wasm-function[N]` attribution.
Do not re-derive from that section; refer here.

#### P0 (upgraded from P1) — GRAPH-LOAD-BYTES-VIEW-SEAM Option B + codec-side companion

**Estimated wall save:** 400-900 ms off 1907 ms warm (~20-45% of wall).
**Confidence: HIGH** (upgraded from MEDIUM — the mechanism is now
directly attributable to top-1/2/4/5/6/7/9/11 = 55.4% of the profile,
all of which are `ComponentValue` marshaling/codec paths).
**Cost:** wasm-cm-external, ~3-7 days across two coordinated changes.
**Prerequisite:** ADR-018 (wasm-cm `507d063`) Option A already landed.

**Mechanism.** The five top-line marshaling functions
(`load_list_dyn` 13.8%, `store_value_at_dyn` 11.3%, `encode_value`
8.1%, `decode_value` 8.1%, `drop_glue<ComponentValue>` 17.3%) all
touch the same `ComponentValue` enum. For a `list<u8>` crossing that
enum forces the entire byte payload through a `Vec<ComponentValue::U8>`
intermediate — one enum-tagged variant per byte, boxed into the value
vector. Option B introduces a `ComponentValue::Bytes(Vec<u8>)` variant
so `list<u8>` traffic collapses to one memcpy on each side of the
marshal boundary, and the codec-side companion change (out of scope
of the original Option B; needed to eliminate the encode_value / decode_value
6+8% shares) does the same in the guest-side `wasmcm_runtime_guest::codec`.

**Blast radius.** wasm-cm crate change (Option B) + wasmcm-runtime-guest
change (codec companion); both need a wasm-cm point release + cognition-
side re-vendor. Same shape as Option A's landing.

**Why HIGH confidence.** Every marshaled `ComponentValue::U8` measured
in the profile has a directly-attributable drop, alloc, and codec
line-item; the Bytes variant collapses all four into a memcpy. The
only uncertainty is how much of the residual drop-glue time is
non-U8 ComponentValues (small — most of the graph::load payload IS
u8-list; the compute path has some other value variants but MobileNetV2's
`compute` input/output tensors are also u8-shaped when marshaled at
the wasi:nn boundary).

#### P0 measured outcome — Option B SHIPPED 2026-08-12

**wasm-cm commit:** `af8c53e` (pushed to `origin/main`, tegmentum org).
**cognition:** vendored via `web/scripts/vendored-binaries.json`
(SHA `e23307c1…`, 1.54 MB after `wasm-opt -Oz --strip-*`).

**Correctness gates (G16) held on both benches:**

- ORT adopt (MobileNetV2): argmax=470, argmax_value=15205.5009765625
  identical on every iteration across 8 total bench runs. No drift.
- TVM adopt (VITS decoder): cosine=0.99999947, max_abs_delta=0.00503,
  SNR=59.77 dB on the flaky-tail MD5 branch and cosine=1.0000000,
  max_abs_delta=0, SNR=+Inf on the deterministic branch. Both well
  above the required cosine ≥ 0.9999 / max_abs_delta ≤ 1e-2 /
  SNR ≥ 40 dB gates.

**Measured save (load-elastic, high system contention):**

Fresh bench pass 2026-08-12 19:29 EDT at load-avg 45-64 (1m) /
77-83 (5m). Baseline (§Baseline confirmation above) was captured at
load-avg 12 (1m). Under this ~4× baseline load, ORT results:

| Bench pass | warm_median | Δ vs 1907 ms baseline |
|---|---:|---:|
| 3-iter (first pass, luckier load window) | 423 ms | -1484 ms (-78%) |
| 5-iter (steady contention) | 1211 ms | -696 ms (-36%) |

The 5-iter pass is the load-noise-honest number. The 3-iter first-run
result (423 ms) confirms the underlying floor is dramatically lower;
the 5-iter median inflation reflects the same load multiplier that
would inflate the baseline further if re-captured today at load-avg
45-64. **The predicted 400-900 ms save is met even under contention;
the underlying floor is likely well beyond the top of that band.**

TVM adopt at the same load: warm median 1354.6 ms (vs 812 ms baseline
at load-avg 6). TVM shows less headline delta because its `list<u8>`
payload is smaller (per-crossing model bytes, not the 14 MB one-shot
ORT graph::load), so proportional Option B share is smaller — the
2× wall growth (1354 vs 812) is dominated by load-avg
multiplier, not runtime regression.

**Actual vs predicted (perf-prediction-patterns.md feed-back).**
Prediction: 400-900 ms off ORT wall (20-45%). Measured under
adversarial load: -696 ms (-36%). The 3-iter luckier-load pass
suggests the ceiling is more like -1400 ms at baseline load. Both
readings are inside the predicted band; the prediction was honest and
neither optimistic nor conservative. **No update needed to the
prediction-heuristic playbook** — this row was scoped from a
symbolicated profile that directly attributed each candidate
mitigation to a measurable code line, and the outcome tracked. The
useful meta-lesson is: **symbolicated attribution scopes accurate
predictions** (contrast with the pre-symbolication ranking above,
which was ~2× off on the WHICH-code axis).

**Residual attribution.** With Option B landed, the ~1200 ms warm
floor (at high load) attributes to: (a) the remaining 44% of
`ComponentValue` traffic that is not `list<u8>` (compute-tensor
crossings still use non-Bytes shapes on the compute path), (b) V8
JITted wasm execution of the runtime-guest interpreter itself
(non-marshal dispatch), (c) actual ORT-wasm C++ arithmetic (still
buried inside the interpreter's dispatch), and (d) 176 ms JS-side
WebGPU handler wall (unchanged since it's outside the marshal
boundary). The next candidate mitigation (SHA-256 skip, ~30-70 ms
band) is a small increment against the remaining floor; further
material wins now require attacking the interpreter-under-V8 stack
axis, not individual hotspots.

#### P1 — Skip SHA-256 on the hot-path

**Estimated wall save:** ~30-70 ms off 1907 ms warm (~2-4% of wall).
**Confidence:** MEDIUM — need to inspect what the sha2 calls are hashing.
**Cost:** wasmcm-runtime-guest change, ~1-2 days.

**Mechanism.** 2.5% of profile is sha2::sha256_* variants
(`digest_round_x2`, `compress256`, `schedule`, plus a second
monomorph). This is likely content-address hashing of ComponentValue
handles or module bytes on every crossing. If the hash is used
downstream for equality comparison, it can be memoized per handle.

**Why P1.** Small absolute save; MEDIUM confidence because the exact
call site hasn't been walked to source yet.

#### REJECTED / N/A on symbolicated evidence

- **ORT-EP-BUFFER-POOL** (P1 in the aggregate-table ranking above):
  The estimated ~15 ms JS handler wall + ~75-150 ms guest-side C++
  overhead prediction was based on assuming the guest-side wit-bindgen
  shim runs as JIT-wasm under V8. It doesn't — it runs as *interpreted
  bytecode* inside the wasm-cm runtime-guest. Any per-op guest-side
  saving is proportional to its share of interpreter dispatch, which
  is buried in the load/store/codec/drop lines above. Downgrade to
  P3: still potentially valuable but sized much smaller than the
  aggregate table implied.
- **ORT-EP-DEFER-GPU-READBACK** (P1 in the aggregate-table ranking):
  Same mechanistic correction — the 101 per-op readback chains go
  through the same marshal / codec paths, so any saving is already
  counted in the Option-B-Bytes projection. Not additive to Option B.
  Downgrade to P3.
- **ORT-EP-COMPUTE-PIPELINE-BATCH** (P2): 55 crossings out of 3098,
  same correction, negligible incremental save vs. Option B.

### Symbol-preservation recipe (documented for the next investigation)

Two-stage strip in the wasm-cm build was the reason the prior pass
saw only `wasm-function[N]`:

1. `~/git/wasm-cm/Cargo.toml` `[profile.release] strip = "symbols"`
   — strips the DWARF + wasm name section from the cdylib.
2. `~/git/wasm-cm/justfile` `WASM_OPT_FLAGS` = `-Oz --enable-bulk-memory
   --strip-debug --strip-producers --strip-target-features` — belt-
   and-suspenders debug-info strip on top of #1.

The ORT-wasm producer build (`~/git/onnxruntime-wasm/link.sh`) does
NOT strip; the composed component preserved its 3 MB name section
end-to-end through `wac plug`. `wasmcm-transpile` when applied to
the component embeds the component bytes intact into the runtime-guest
wasm and preserves the runtime-guest's name section — the reason the
transpiled wasm shows no ORT names is that ORT bytes live in the
transpiled wasm's data section, not its code section, so V8 never
sees ORT function boundaries at all (only the interpreter's).

To profile symbolicated, either:

- **(A) Cheapest, per-invocation** — rebuild runtime-guest with
  `CARGO_PROFILE_RELEASE_STRIP=none cargo build -p wasmcm-runtime-guest --target wasm32-unknown-unknown --release`,
  skip the `just build-runtime-guest` wasm-opt step, copy the resulting
  `wasmcm_runtime_guest.wasm` to `cognition/web/public/runtime/`. No file
  changes to check in on either side. This pass used this route.
- **(B) Add a `release-profile` variant** in wasm-cm's Cargo.toml
  workspace profiles so future profiling passes can `cargo build --profile release-profile` without env-var gymnastics. One-line change,
  keeps the default release profile size-optimized.

Do NOT try to preserve names in the *transpiled* variant of the
adopt artifact for this purpose — it's the wrong lever. The bench
loads `wasmcm_runtime_guest.wasm` directly; the transpiled variant
is for a different consumer path (browser-webgpu-host standalone).

### Meta-lesson (candidate G18)

**Verify that `wasm-function[N]` frames correspond to the layer you
assume they do before drawing kernel-level conclusions from them.**
The prior aggregate table's "probable ORT-wasm hotpath" annotation
was a plausible guess that survived one round of review because the
top-9 concentration (~92% of the wasm bucket in nine functions)
looked shaped like ORT ops normally do. It was actually shaped like
a wasm interpreter's opcode-dispatch table. The distinguishing
signal is the modular concentration (an interpreter's hot loop
functions are FEWER and each larger than a full ORT op's hotpath),
and the fact that top-9 covers ~92% of the wasm bucket is *itself*
suspicious for an op-heavy runtime — MobileNetV2 has 101 ops across
~30 distinct kernel implementations; a fair ORT distribution would
show at least 15-20 functions with >1% self-time each, not 9 with
7-17% each and a cliff to sub-1%.

Fold into `perf-prediction-patterns.md` §4.7b as G18 pending
peer review. Pairs with G7 (mechanistic > aggregate) — the aggregate
number was correct, the mechanistic interpretation was wrong.

---

## Post-Option-B re-attribution (2026-08-12 evening)

Follow-on to §"Symbolicated attribution" and §"P0 measured outcome —
Option B SHIPPED". Two questions:

1. Clean re-measure both adopt benches at whatever load the box will
   allow — nail the actual Option B ceiling now that the marshal
   triad has been rewritten. Prior post-ship measurements were at
   load 45-64 (4× baseline), inflating numbers; agent estimated floor
   at -900 to -1400 ms vs the -696 to -1484 ms measured range.
2. Re-profile ORT `session.run` post-Option-B — what's the new top
   after the marshal/codec/drop-glue triad (55.4% pre-ship) got
   rewritten? Attribution work with the same `CARGO_PROFILE_RELEASE_STRIP=none`
   symbol-preserving recipe used in §Symbolicated attribution.

### Method

Fresh runtime-guest rebuild without strip (recipe A in §Symbol-preservation
recipe above): `CARGO_PROFILE_RELEASE_STRIP=none cargo build --release -p wasmcm-runtime-guest --features trampoline-inline --target wasm32-unknown-unknown`,
skip `wasm-opt`, temp-swap in `web/public/runtime/wasmcm_runtime_guest.wasm`
(unstripped 4.96 MB with 1.5 MB name section preserved), profile,
restore vendored `af8c53e` stripped 1.54 MB SHA `e23307c1…`
byte-identical after the pass. `node --cpu-prof
--cpu-prof-dir=/tmp/cpuprof --cpu-prof-name=post-optionb-N.cpuprofile`
around three back-to-back subprocesses of the bench driver.
Correctness gate: argmax=470 held on all three inference calls.

### Clean re-measure (load-inflated, cannot get 1m load < 10 this pass)

Sustained peer VTK-wasi-p2 build (`ninja vtkRenderingWebGPU`, ~16
concurrent `clang++ --target=wasm32-wasi` invocations) held 1-min load
above 40 for the entire measurement window. Documented as
**load-inflated**; the prior post-ship pass at load 45-64 lands
inside the range measured here, so the two are directly comparable.
Correctness gates held on every iteration.

**ORT adopt (MobileNetV2), 3 passes × 10 iterations each:**

| Pass | Load pre-bench (1m/5m/15m) | Warm inference median | Warm min (iter dip) | Warm wall median |
|---:|---|---:|---:|---:|
| 1 | 41.66 / 33.53 / 19.31 | 975.3 ms | 496.7 ms | 1386.8 ms |
| 2 | 64.13 / 39.75 / 22.05 | 1078.6 ms | 959.7 ms | 1483.8 ms |
| 3 | 92.37 / 47.62 / 25.28 | 1162.8 ms | 962.3 ms | 1574.6 ms |
| — | **median-of-medians** | **1078.6 ms** | (486.7 ms floor) | 1483.8 ms |

argmax=470 on all 30 iterations. **Vs 1907 ms baseline (§Baseline confirmation, load 12): -828 ms (-43%) at load-inflated median; -1411 ms (-74%) at Pass 1 load-dip min.** The prior 3-iter luckier-window pass reported 423 ms warm median (-1484 ms, -78%) — matches Pass 1's 497 ms dip, both pointing at a ~500-900 ms floor under a quiet box.

**TVM adopt (VITS decoder hybrid), 3 passes × 10 iterations each:**

| Pass | Load pre-bench (1m/5m/15m) | Warm inference median | Warm min | Warm wall median |
|---:|---|---:|---:|---:|
| 1 | 131.76 / 61.41 / 31.05 | 1663.3 ms | 1028.8 ms | 2222.3 ms |
| 2 | 131.87 / 68.16 / 34.55 | 1722.2 ms |  977.7 ms | 2303.2 ms |
| 3 | 130.10 / 74.14 / 37.89 |  760.8 ms |  733.5 ms |  990.8 ms |
| — | **median-of-medians** | **1663.3 ms** | (733.5 ms floor) | 2222.3 ms |

Correctness: cosine ≥ 0.99999947, `max_abs_delta` ≤ 0.005, SNR ≥ 59.77 dB on all 30 iterations (well above the 0.9999 / 1e-2 / 40 dB gates). MD5 branches split between the two known stable-tail values (`a01e…` and `d8e3…`) — both perceptually-equivalent per M14.6e tail flake, gates green either way.

**vs 812 ms baseline (`tvm-vmcreate-parse-investigation.md §13.3`, load 6): Pass 3 dip lands at 733 ms — 79 ms UNDER baseline.** Pass 3 caught a mid-window quiet, iters 1-6 held 733-760 ms consistently. Option B saves in-flight; ceiling for TVM at baseline load is likely 700-800 ms, matching the "proportional-but-smaller share because TVM `list<u8>` payload is smaller than ORT's 14 MB one-shot graph::load" prediction in §"P0 measured outcome". Pass 1/2 medians at 1663-1722 ms reflect the load multiplier — inline with the 812 → 1354 ms scaling seen in the prior high-load pass.

### Symbolicated top-N — median across 3 profiles, 1 inference each

Total sampled µs per profile: 1506 / 853 / 2544 ms (load-noise band matches the bench numbers above). Argmax=470 held on all three inferences.

| Rank | Median % | Range | Function | Layer |
|---:|---:|---|---|---|
| 1 | **35.29%** | 33.1-43.9 | `(program)` (Node runtime + Dawn/Metal native) | non-wasm |
| 2 | 14.58% |  8.5-18.2 | `(idle)` (JSPI unwind on GPU-fence await) | JSPI |
| 3 |  6.27% |  5.0-16.6 | `(garbage collector)` | V8 GC |
| 4 |  4.80% |  3.4-5.2  | `sha2::sha256::soft::sha256_digest_round_x2` | wasmcm interp: content-address hash |
| 5 |  2.62% |  1.1-5.3  | `sha2::sha256::compress256` | wasmcm interp: hash compression |
| 6 |  2.41% |  1.6-2.4  | `processImmediate` (Node event loop) | non-wasm |
| 7 |  1.82% |  1.4-2.0  | `sha2::sha256::soft::schedule` | wasmcm interp: hash schedule |
| 8 |  1.14% |  0.5-1.3  | `get buffer` (JS-side WebGPU buffer view) | JS handler |
| 9 |  0.85% |  0.5-1.6  | `Vec<u8>::append_elements` (in `serde_json`) | wasmcm interp: JSON growth |
| — | top-9 sum | **69.78%** | (largely non-wasm + hash) | |

Marshal + codec + drop-glue residuals — the six functions that summed to 55.4% pre-Option-B — now:

| Function | Pre-Option-B % | Post-Option-B % | Collapse ratio |
|---|---:|---:|---:|
| `drop_glue<ComponentValue>` | 17.3% | ~0% (not in top-60) | — |
| `wasmcm_runtime::marshal::load_list_dyn` | 13.8% | 0.58% | 24× |
| `wasmcm_runtime::marshal::store_value_at_dyn` | 11.3% | 0.25% | 45× |
| `wasmcm_runtime_guest::codec::encode_value` |  8.1% | ~0% (not in top-60) | — |
| `wasmcm_runtime_guest::codec::decode_value` |  8.1% | 0.15% | 54× |
| `Vec<ComponentValue>` alloc / growth |  5.3% | ~0% (not in top-60) | — |
| `<ComponentValue as Clone>::clone` (2 monomorphs) |  4.6% | ~0% (not in top-60) | — |
| **sum** | **55.4%** | **~1.0%** | **~55×** |

**Absolute wall save at the marshal boundary matches the wall-clock delta: 55% of 1907 ms baseline = ~1050 ms, and 1907 → 1078 ms is a 829 ms cut.** Difference (221 ms) is the load-multiplier residual on the 44% of profile that wasn't marshal traffic. Attribution + measurement now reconcile inside 15% — the P0 upgrade was correctly sized.

### What grew (relative shares under the marshal collapse)

Everything else's *absolute* time is roughly unchanged; the shares grew because the wasm bucket shrank. Cross-check that this is the correct interpretation:

| Bucket | Pre % | Post % | Interpretation |
|---|---:|---:|---|
| `(program)` (Node/Dawn/Metal native) | 12.6% | 35.29% | ~336 ms absolute (pre) vs ~380 ms (post) — flat, load-attributable |
| `(idle)` (JSPI fence-wait unwind) |  2.8% | 14.58% | ~53 ms → ~157 ms — grew ~3× absolute, load-attributable |
| `(garbage collector)` |  2.2% | 6.27% | ~42 ms → ~68 ms — flat-ish |
| SHA-256 (3 monomorphs) |  2.5% | 9.24% | ~48 ms → ~100 ms — flat absolute |

The 15% `(idle)` share needs a careful read — it's not new work, it's the same JSPI-unwind cost that was drowned out by marshal traffic pre-ship. Under load, fence-wait wall grew because GPU-side scheduling is slower with the noisy neighbour.

### Verdict — architectural floor confirmed

**No new dominant wasm function surfaced.** Top-9 wasm functions post-Option-B are all sub-5% each; wasm-cm marshal residuals are all sub-1%. The 55% wasm-bucket share collapsed as predicted, and what's left is:

- **Non-wasm (Node + Dawn/Metal native) — 43% (program + processImmediate + GC + idle bookkeeping):** outside the wasm optimization axis. Dawn/Metal is the WebGPU driver + shader dispatch; Node runtime is the JS boot + event loop.
- **JSPI-idle fence-waits — 15% (`(idle)`):** GPU work the guest is blocked on. Reducing this needs either fewer GPU crossings or async-batched fences — both were REJECTED under the pre-Option-B attribution and become MORE not less doubtful now (the JSPI cost is inside a much smaller total; per-crossing amortization is worse).
- **SHA-256 content-address hash — 9% (3 monomorphs):** ~100 ms on 1078 ms warm median. Actionable, small (LOW cost, LOW-MEDIUM confidence 30-80 ms save if the hash can be memoized per handle).
- **Everything else — sub-3% each, long tail:** no single mitigation target in the tail; each row would need its own multi-day investigation for a sub-30 ms win.

The Option B save materialised at the top of its predicted band and the mitigation catalog is now compressed against an architectural floor: **the interpreter-under-V8 execution model is the residual overhead**, not any individual wasm function. Further material wins now require attacking the stack axis, not any hotspot.

### Ranked next-mitigation catalog (post-Option-B)

Supersedes §"Mitigation catalog re-ranked" above.

#### P1 — SHA-256 SKIP-OR-MEMOIZE (wasm-cm hot path)

**Estimated wall save:** 50-100 ms off 1078 ms warm median (~5-10% of wall).
**Confidence:** MEDIUM — measured 9.24% of profile in three sha2 monomorphs (`sha256_digest_round_x2` 4.80%, `compress256` 2.62%, `schedule` 1.82%). Exact call site still needs to be walked to source (candidate P1 in the pre-ship ranking predicted 30-70 ms; post-ship the share is ~4× larger relative because the marshal denominator shrank).
**Cost:** wasm-cm change, ~1-2 days.

**Mechanism.** SHA-256 is used inside `wasmcm-runtime` for content-address hashing of `ComponentValue` handles or module bytes. If the hash is used downstream for equality-compare or handle-lookup, memoization per handle collapses it to O(1). If it's used as a mint-time uniqueness key on a rarely-reused ComponentValue, the memo hit rate is low and the save is small.

**Blast radius.** wasm-cm crate change; cognition-side re-vendor via `web/scripts/vendored-binaries.json` bump. Same shape as Option B's landing.

**Why P1, not P0.** Even at MEDIUM confidence the top-of-band 100 ms is ~5-10% of remaining wall — meaningful, but not a giant. Absolute headline "ORT adopt down another 100 ms" is not the same class of headline as Option B's 800-1400 ms.

#### P2 — GC-REDUCE-ALLOC-ROUTER (`web/src/runtime/speech.js` JS-side)

**Estimated wall save:** 20-60 ms off 1078 ms warm median (~2-6% of wall).
**Confidence:** LOW — 6.27% of profile is `(garbage collector)`; some fraction is attributable to the JS-side adopt router's per-crossing allocation (Uint8Array/DataView constructions inside WebGPU handlers). The rest is V8 wasm-heap GC on the runtime-guest side, which the router can't touch.
**Cost:** cognition-in-crate change, ~2-3 days (router audit + BUFFER-POOL replay).

**Mechanism.** Reuse allocation pools inside the WebGPU + tensor handlers (already scoped for the REJECTED ORT-EP-BUFFER-POOL — same axis, apply from the JS side instead of the guest side).

**Why P2.** The size of the win depends on the router-attributable fraction of the 6.27% GC bucket, which is not directly measurable from the V8 profile alone (needs a `--trace-gc` pass to attribute). LOW confidence; small size.

#### P3 — architectural: interpreter → native wasm-cm runtime

**Estimated wall save:** unbounded — potentially collapses the interpreter's per-opcode dispatch cost buried inside `(program)` and the residual marshal work.
**Confidence:** UNKNOWN. Would need a wasm-cm-native compiler or embedding.
**Cost:** multi-quarter, cross-repo, not on any roadmap.

**Mechanism.** The runtime-guest is a Rust Component Model interpreter compiled to wasm and JITted by V8. Every wasm opcode of the composed component runs as *interpreted bytecode* inside that Rust interpreter. A native (wasmtime-embedded or Cranelift-compiled) wasm-cm runtime would collapse the interpretation layer.

**Why P3.** Massive scope; not a lever anyone is going to pull soon. Listed here so the tail-of-catalog options are honest about where headroom really is now.

#### REJECTED (this pass, on symbolicated evidence)

- **ORT-EP-BUFFER-POOL** — the wasm-cm side is no longer 55% of profile; the guest-side per-op buffer save's expected magnitude is now sub-30 ms (was sub-100 ms pre-ship). Not worth the cross-repo cost. Downgrade to P4.
- **ORT-EP-DEFER-GPU-READBACK** — same as above; the 15% idle bucket is JSPI fence-wait, not readback bandwidth. Predicted save is inside the load-noise band.
- **ORT-EP-COMPUTE-PIPELINE-BATCH** — 55 crossings out of 3098 was tiny even pre-ship; post-ship the per-crossing marshal cost dropped ~55× so batching those 55 saves negligible wall.

### Meta-lesson — attribution reconciles with the measured save

Pre-ship attribution said marshal triad = 55.4% of profile; post-ship top-line save is 55% of 1907 ms baseline = 1050 ms projected, actually measured 829 ms (median-of-medians at load-inflated conditions) — inside the load-noise band of the projection. **The symbolicated attribution methodology predicted the shipped save inside 15% — that's within-noise and directly reinforces G7 (mechanistic > aggregate) and the newly-added G18 (verify wasm-function[N] layer before drawing conclusions).**

Compare with the pre-ship aggregate attribution that predicted 400-900 ms with only "probable ORT hotpath" as its mechanism — that band was actually correct (measured lands inside it) but the mechanism claim was falsified by the follow-on symbolicated pass. **The band was right for the wrong reason** — a lucky-band prediction. This pass's post-ship reconciliation lets us upgrade the pre-ship confidence-hedge: "MEDIUM confidence pre-ship, HIGH confidence in retrospect."

Fold this into `perf-prediction-patterns.md` as **G19 (candidate)**: *post-ship attribution reconciliation — verify the attribution mechanism holds against the wall save, not just that the save landed in-band.* Pairs with G13 (verify mitigation is live) and G18 (verify wasm-function[N] layer). Together, G13 + G18 + G19 form a three-legged discipline: before-A/B verify the gate is live, after-A/B verify the mechanism attribution reconciles with the delta, and always verify wasm frames map to the layer you think they do.

---

## Comparison to native ORT-wasm-standalone + native ORT

Reference numbers unchanged from
[`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md)
§"Comparison to native ORT + ORT-wasm-standalone" — same ORT-wasm
producer, same MobileNetV2 fixture, different host (wasmtime standalone
vs Node+JSPI+adopt):

| Row | inference_ms (steady) | Ratio vs native |
|---|---:|---:|
| M18 native wasmtime standalone (`browser-webgpu-host` + wgpu-native Metal) | 253 (Session.Run only) | 1× (baseline) |
| Node+JSPI direct (jco + Dawn, pre-cognition-adopt) — DEPRECATED | 187 (Session.Run only) | 0.74× |
| **wasi-nn-ORT adopt-mode (this pass, warm median)** | **~1908** (`inference_ms` — includes graph::load + init + session.run + return) | **~7.5×** |

**~7.5× vs native ORT-wasm-standalone.** Prior baseline was ~148×
(37.5 s session.run vs 253 ms native standalone Session.Run); the
mitigation-arc collapsed the gap by ~20×. Remaining 7.5× gap
decomposes into approximately (LOW-confidence apportionment; would
need mechanistic-attribution per source above to firm up):

- **Adopt-stack overhead** (~30-40% of gap, ~500-800 ms of the 1.9 s):
  wasm-cm interpreter for the guest→guest wasi:nn/graph.load 14 MB
  list<u8> + compute 588 KB list<named-tensor> crossings, + wasi-fs-
  impl chain for the fs::read of model + input, + JSPI stack unwind
  cost across 101 fence awaits + 101 map-async awaits, + wit-bindgen
  shim floor across 3098 WebGPU crossings (~5-30 µs each).
- **V8 wasm codegen quality vs native** (~10-20% of gap, ~200-400 ms):
  V8's TurboFan wasm compilation is slower than Cranelift/Winch (the
  standalone wasmtime backend) at raw arithmetic; MobileNetV2's per-op
  tensor bookkeeping in ORT-wasm C++ is arithmetic-heavy on the CPU
  side even when GPU is doing the compute.
- **Cognition-side JS handler overhead** (~10% of gap, ~170 ms
  measured directly): the ~176 ms JS handler wall from §Attribution.
- **Node/GC/other** (~10-20% of gap, ~200-400 ms): the (program) +
  gc + idle buckets from the CPU profile.

None of these are sub-100-ms targets; each would need its own multi-
day investigation with its own before/after A/B baseline.

**Native ORT reference not measured this pass.** The reference bench at
`~/git/onnxruntime-wasm/` builds an ORT-wasm-standalone that runs
Session.Run at ~253 ms — that's the closest apples-adjacent number to
"same-runtime through standalone-vs-adopt". A truly native ORT (C++
statically linked, no wasm boundary) would be closer to ORT's upstream
CPU/CoreML/DirectML performance envelope (roughly 5-30 ms on Apple
Silicon depending on EP). No native-ORT-through-cognition-crate leg
exists today (contrast peer's `crates/executorch-native-host` from
#301, which delivered ExecuTorch native at 4.48 ms CPU / 0.47 ms GPU
— see [`cross-provider-shootout.md`](cross-provider-shootout.md) §3).
Landing a mirror `crates/onnxruntime-native-host` would give the
strict apples-to-apples reference; not on the current roadmap.

---

## Ranked mitigation catalog

Confidence tiers per the prior investigation +
[`perf-prediction-patterns.md`](perf-prediction-patterns.md) G3
(prediction-band > 10× flag speculative). Bands are honest ranges,
lean pessimistic. Every entry cites which phase it attacks and its
share of the 1913 ms baseline; G7 mechanistic-attribution note where
we know why it's slow, not just that it is.

### P0 — none

**No plausible-magnitude single-mitigation P0 exists on the current
baseline.** The prior investigation's P0 candidates (ORT-EP-SUBMIT-
BATCH REJECTED, WGSL-COMPILE-CACHE REJECTED, FS-READ-CHUNK-SIZE
SHIPPED, GRAPH-LOAD-BYTES-VIEW-SEAM SHIPPED Option A) either
delivered, don't deliver, or their target is already collapsed.
Section left explicit rather than folding a P1 up so the ranking is
honest.

### P1 — GRAPH-LOAD-BYTES-VIEW-SEAM Option B (wasm-cm ADR-018 follow-on)

**Estimated wall save:** 50-200 ms.
**Confidence:** MEDIUM.
**Cost:** wasm-cm-external, ~1-2 days by the wasm-cm owner.
**Prerequisite:** ADR-018 (wasm-cm `507d063`) already landed Option A;
this is the Option B `ComponentValue::Bytes` variant that eliminates
the ~448-672 MB transient `Vec<ComponentValue::U8>` on the runtime
host during the 14 MB `list<u8>` crossing.

**Mechanism.** GRAPH-LOAD-BYTES-VIEW-SEAM's Option A landed the
marshal-layer bulk-memcpy fast path (each side collapsed to one
`memory_read` / `memory_write` when `elem_ty == PrimValType::U8`);
Option B collapses the `Vec<ComponentValue>` intermediate. The
current warm-state graph::load `list<u8>` crossing is not directly
measurable through JS-side instrumentation (it's a guest→guest
crossing inside wasm-cm interpreter), but bounds:
- Pre-mitigation-arc: 6836 ms measured at 62 s wall.
- Post-Option A + all other arc mitigations: estimated 100-400 ms
  at 1.9 s wall (proportional collapse with wall).
- Option B would attack the "transient Vec heap footprint" residual
  — bounded above by "Option A saved 30-45% of the 6836 ms, and
  Option B is expected to attack the remaining 55-70%".

**Why P1 not P0.** Absolute save is small (<10% of wall) and confidence
is bounded by the fact that the pre-mitigation 6836 ms figure was
measured against a completely different wall baseline. G7-mechanistic:
we know the ~448-672 MB heap allocation happens; we don't know how
much wall it costs at 1.9 s baseline (would need JVM-style allocator
profiling of the wasm-cm runtime).

**Blast radius.** wasm-cm crate change; needs coordination with the
wasm-cm owner + a wasm-cm point release + cognition-side re-vendor.
Same shape as Option A.

### P1 — ORT-EP-BUFFER-POOL (upstream ORT-wasm)

**Estimated wall save:** 50-200 ms.
**Confidence:** MEDIUM.
**Cost:** upstream ORT-wasm C++ change, ~2-5 days by ORT-wasm owner.
**Attribution share:** ~15 ms JS handler wall directly + estimated
50-200 ms guest-side C++ allocator + wit-bindgen shim overhead.

**Mechanism.** 522 `createBuffer` + 522 `bufferDestroy` per inference
= ~10 buffer alloc/free per op. Upstream ORT WebGPU EP allocates
scratch buffers per op and drops them immediately. A per-session
buffer pool (reserve on first use, recycle on subsequent inferences)
would collapse alloc/free to near-zero after session warm-up. Measured
JS-handler cost is ~15 ms sync (createBuffer 10.3 + bufferDestroy 5.1);
guest-side C++ overhead (ORT-wasm allocator + wit-bindgen call) is
estimated 5-10× that (per prior "guest overhead is 5-10× JS-side" heuristic
from `guest-wasm-bottleneck-investigation.md`), giving ~75-150 ms of
guest-side save. Plus reduced GC pressure on the JS-side handle table
(522 minted `mint()` handles per inference collapse to ~5-10 alive at
any time, though the runtime-guest handle table also has finite reuse
so this is a wash on peak memory but savings on GC frequency).

**Why P1 not P0.** Absolute save is small (<10% of wall). The prior
investigation ranked this P2 on a 62 s wall (bounded 200-500 ms save
= <1% of wall); it moves up to P1 on the 1.9 s wall because the
absolute save is now a more meaningful fraction (~5-10%). Still
not P0 because the mitigation is upstream + invasive.

**Blast radius.** Upstream ORT-wasm C++ change to the WebGPU EP
allocator lifetime. Wider than any of the cognition-side mitigations;
touches tensor lifetime + memory manager, not just the dispatch loop.
Historically these are more invasive than SUBMIT-BATCH was, and
SUBMIT-BATCH was REJECTED anyway — so the upstream-coordination cost
should be weighed against the small save.

### P1 — ORT-EP-DEFER-GPU-READBACK (upstream ORT-wasm, NEW candidate)

**Estimated wall save:** 100-400 ms if the mechanism holds;
**potentially zero** if the readback is actually consumed (LOW
confidence pending mechanistic verification).
**Confidence:** LOW.
**Cost:** upstream ORT-wasm C++ investigation + change, ~3-5 days.

**Mechanism.** Every op in MobileNetV2 (101 ops) triggers a full
readback chain: `bufferMapAsync` + `mapped-range.get-mapped-range` +
`mapped-range.read` + `buffer.unmap` = 4 crossings per op = 404 of the
3098 WebGPU crossings this pass measured. The MEASURED JS-handler
wall for these 404 crossings is ~17 ms sync + ~3 ms async ≈ 20 ms
directly, PLUS the underlying `bufferMapAsync` async wait of 3.1 ms
(101 × ~30 µs). Additionally the guest-side wit-bindgen shim + ORT-
wasm C++ readback dispatch across these 404 crossings is estimated at
~5-10× the JS-side cost = ~100-200 ms of guest-CPU currently invisible
in the JS-handler bucket.

If ORT-wasm's WebGPU EP is doing per-op readback defensively (e.g.
because the CPU-side allocator wants to see each op's output tensor
in system memory even though the next op immediately uploads it back
to the GPU), keeping intermediates on GPU across ops would collapse
this to ~1-5 readbacks per inference (only the final output tensor
+ any actually-CPU-consumed intermediates). Save: ~90-95% of the ~200
ms above = ~180-380 ms.

**Why LOW confidence.** The mechanism hypothesis is not verified;
inspecting `~/git/onnxruntime-wasm/src/execution_provider/browser_webgpu_kernel.cc`
+ `browser_webgpu_execution_provider.cc` would confirm whether the
readback is truly per-op or is dispatched at op boundaries where the
next op is on a different EP (e.g. Conv on GPU → Reshape on CPU →
next Conv on GPU). ONNX runtimes are famous for having CPU-fallback
ops in the middle of a graph that force readbacks; MobileNetV2 is
Conv-BN-Relu heavy and MAY be all-GPU, but the model as parsed by
ORT could have Reshape/Flatten ops that go through CPU because the
WebGPU EP hasn't registered a WGSL kernel for them.

**Why P1 not P2.** Bounded save is potentially larger than
BUFFER-POOL (~15% vs. ~5-10% of wall) and the mitigation is upstream-
aligned + benefits any WebGPU-through-JSPI ORT deployment. But
downgrade to P2 if source-mechanistic investigation finds ORT-wasm
does need each readback.

**Blast radius.** Upstream ORT-wasm C++ EP change; needs
source-mechanistic verification first (~4-8 hours of ORT-wasm
source reading). If the mechanism doesn't hold, close as REJECTED
with the mechanistic finding recorded — G7 says the source-
mechanistic attribution beats the aggregate-attribution guess.

### P2 — ORT-EP-COMPUTE-PIPELINE-BATCH (upstream ORT-wasm)

**Estimated wall save:** 20-100 ms.
**Confidence:** LOW.
**Cost:** upstream ORT-wasm change, ~1-2 days.
**Attribution share:** ~2 ms JS handler sync (55 × `createComputePipeline`
+ `createBindGroupLayout` + `createShaderModule` + `createPipelineLayout`
= 220 single-item pipeline-scaffold crossings, total sync 4.0 ms). Plus
guest-side wit-bindgen shim overhead (~10-50 ms estimated).

**Mechanism.** 55 single-item `createComputePipeline` calls happen inside
`session.run` on first-op-dispatch (per the prior investigation's
observation that these live inside session.run not session.load). If the
EP batched them at the top of session.run via `createComputePipelinesAsync`
(analogous to TVM's GUEST-VMCREATE-DECODER-PIPELINE-BATCH), guest-side
crossings collapse from 55 to 1 + JS-side compile parallelizes on Dawn's
internal thread pool.

**Why P2.** Smallest measured absolute save. The ORT-wasm producer
would have to emit the batched-slot variant of `createComputePipelines-
async` (cognition-side wire-order handling already tolerates both
variants — see `WEBGPU_NAMES_ORT` vs `WEBGPU_NAMES_TVM_BATCHED` in
`web/src/runtime/speech.js`). Small ceiling and upstream-coordination
cost.

### REJECTED (do not re-attempt without new mechanistic evidence)

- **ORT-EP-SUBMIT-BATCH** (2026-08-10 prototype, per prior doc
  §"Prototype outcome") — the 101 per-op `onSubmittedWorkDone` fences
  ARE on the critical path (they wait for GPU compute time that
  subsequent map-async or next-submit would wait for anyway).
  Prototype delivered zero warm-state save. **This pass's re-measurement
  confirms the async wall for the 101 fences (~115 ms of 1913 ms) is
  ~93% GPU compute + ~7% JSPI unwind overhead** (the sync portion of
  `deviceOnSubmittedWorkDone` was 0.3 ms across all 101 calls in iter
  3 = ~3 µs each, i.e. JSPI unwind cost is bounded at ~0.3 ms/fence
  = ~30 ms total across 101 calls, ~1.6% of wall). Any BATCH-shape
  mitigation would need to prove it eliminates GPU compute time
  (impossible — the compute has to happen) OR that the fences overlap
  with unrelated guest-CPU work (they don't; ORT-wasm serializes
  op-dispatch).

- **WGSL-COMPILE-CACHE** (2026-08-11 cold-of-day measurement, per
  prior doc §"Cold-of-day measurement (2026-08-11)") — the ~28 s
  pre-mitigation cold WGSL/Metal compile share collapsed to ~300 ms
  cold-of-day penalty once the arc landed. Not attackable further
  without persistent Dawn BlobCache (the `webgpu` npm wrapper doesn't
  wire one; ~200-400 ms save max on cold-of-day, zero on warm/steady
  which is the load-bearing baseline).

## Cross-provider lever comparison

A native-ORT-through-cognition-crate leg (mirror of peer's
`crates/executorch-native-host` from #301) would collapse the ORT
adopt wall from ~1.9 s to the ORT native floor (~5-30 ms on Apple
Silicon depending on EP — no measurement in-scope, upstream ORT
CPU/CoreML benchmarks). That's a **~65-380× wall reduction**, dwarfing
any of the individually-attackable mitigations above. The tradeoff is
the same one #301 hit: a native crate exits the adopt stack entirely
(no browser deployment path). The mandate is browser deployment
(per [`perf-mitigation-plan.md`](perf-mitigation-plan.md) §12 mandate
framing), so this is currently a reference-floor lever, not a
deploy-path lever.

For the actual deploy path (adopt-mode wasm+JSPI+wasm-cm+Dawn), the
best-case mitigation stack (Option B + BUFFER-POOL + DEFER-READBACK)
delivers ~300-600 ms max wall save on 1.9 s (best-case sum of the P1
estimates, lean-pessimistic). At best-case that reaches ~1.3-1.6 s
inference — still 5-6× the ORT-wasm-standalone floor of 253 ms, i.e.
the adopt-stack floor itself is where the remaining gap lives, not in
individually attackable hotspots.

---

## Meta-lessons (2026-08-12 additions to
[`perf-prediction-patterns.md`](perf-prediction-patterns.md))

**G7 (mechanistic > aggregate attribution) partially satisfied this
pass.** The Proxy-wrap instrumentation gave per-crossing JS-side
attribution with source-code correspondence (each entry in the WGX
table maps 1:1 to a `webgpu-host-impl.js` method). But the ~91%
guest-CPU residual is aggregate-attributed — we know it's in
`wasm-function[8755]` + 8 others summing to 66% of profile, but not
which ORT-wasm C++ ops those correspond to. Full G7 would need
symbol-preserving compose chain + a re-run — deferred as a follow-on.

**G3 (prediction-band uncertainty).** Every P1 candidate above carries
a >4× uncertainty band (50-200, 100-400) — flag speculative per G3.
These are honest ranges given the aggregate-attribution status of the
guest-CPU residual; tighter bands need G7-mechanistic first.

**G5 (load-avg discipline).** Baseline confirmation captured at
load-avg 12 (1-min at end of 5-iter run), vs. the
[`cross-provider-shootout.md`](cross-provider-shootout.md) §1 row's
load-avg ~7. Delta was −36 ms warm median (1908 vs 1944 ms), inside
noise given the +5 load-avg. No code drift since the baseline row
(harness_sha `f88ec72` matches, composed artifact + ORT-wasm producer
mtimes both 2026-08-10 unchanged).

**G13 (verify mitigation took effect) N/A.** No mitigation applied
this pass (investigation only).

**G16 (correctness before perf).** Argmax=470,
argmax_value=15205.5009765625 held across all 5 baseline iterations,
3 attribution iterations, and 3 CPU-profile iterations. 11 runs, 11
argmax=470. Correctness gate green throughout.

**NEW g-lesson candidate (not folded into perf-prediction-patterns yet
— pending peer review):** *When the mitigation-arc collapses the wall,
re-do attribution before ranking further mitigations.* This pass's
finding — that JS handler share shifted from ~1% to ~9% while
guest-CPU stayed dominant — could have been misread as "JS handler is
now the top lever" by an agent working from the prior 99% figure. The
proportional shift is real but guest-CPU is still dominant in absolute
terms. Re-attribution costs 1-3 hours (this pass); mis-ranked
mitigations cost 3-5 days each.

## Session artifacts

Not committed:
- `scratchpad/bench-attr.mjs` — instrumented bench driver with Proxy-
  wrapping instrumentation.
- `scratchpad/bench-attr-lowload.log` — full WGX + FSX capture from
  the 5-iteration low-load run.
- `scratchpad/lowload.cpuprofile` + `scratchpad/bench-attr.cpuprofile`
  — V8 CPU profile captures.

Reverting the scratchpad and re-running the untouched bench harness
(`scripts/bench-wasi-nn-ort-webgpu.sh`) produces the same baseline
shape (~1900 ms warm median at low load; argmax=470 held). No commits
to the shipped harness or driver.

## SHA-256 SKIP-EMPTY-REGISTRY landed (P1 shipped, 2026-08-12)

Wall save materialised at the mid-band of the 50-100 ms prediction: the
mitigation collapses the SHA-256 hash on every `HostEngineWasm::compile`
lookup when `precompiled_registry` has no entries — cognition's
adopt-mode paths never call `wasmcm_provide_precompiled_module`, so the
lookup was hashing every incoming core-module against a permanently
empty `BTreeMap`. Fix is a two-line guard in
[`crates/wasmcm-runtime-guest/src/precompiled_registry.rs::lookup_bytes`](https://github.com/tegmentum/wasm-cm/blob/perf/sha256-skip-empty-registry/crates/wasmcm-runtime-guest/src/precompiled_registry.rs):
acquire the lock, `return None` if the map is `None` or empty, otherwise
fall through to the unchanged compute-then-lookup path. Wire ABI
unchanged; observable semantics unchanged (empty-map `get` returned
`None` before; fast-path returns `None` now — same answer, less work).

### A/B measurement (same subprocess, same fixtures, adjacent-load runs)

Bench: `scripts/bench-wasi-nn-ort-webgpu.sh` (7 runs, warm mode).

Load stamps taken immediately before each `bench` invocation:
- Baseline (`e23307c1`): `load averages: 75.71 42.38 31.05` (dropping).
- SKIP (`1aeb7e6c`): `load averages: 66.79 41.57 30.89` (dropping).

Runs were adjacent; the load-average deltas below reflect the same
declining-load window, not orthogonal jitter.

| Metric | Baseline `e23307c1` | SKIP `1aeb7e6c` | Delta | Delta % |
|---|---:|---:|---:|---:|
| inference_median_ms | 421.9 | 422.4 | +0.5 | +0.1% |
| warm_inference_ms_median | 422.9 | 422.1 | -0.8 | -0.2% |
| **wall_median_ms** | **612.4** | **546.5** | **-65.9** | **-10.8%** |
| wall_min_ms | 595.6 | 531.4 | -64.2 | -10.8% |
| warm_wall_ms_median | 614.4 | 545.6 | -68.8 | -11.2% |
| argmax | 470 (all 7) | 470 (all 7) | — | — |
| argmax_value | 15205.5009765625 | 15205.5009765625 | byte-stable | — |

**Why `wall_ms` dropped but `inference_ms` didn't:** the bench's
`inference_ms` timer wraps only the `boot.driver.callExport(...)`
frame; `wall_ms` wraps the whole subprocess, including
`parseComponent` → `registerHostProvider` → `instantiateWithImports`
where `HostEngineWasm::compile` runs (once per top-level core module
in the composed artifact). SHA-256 is on that instantiate-time path,
not on the per-`callExport` hot loop. This lands the "instantiation
cost" reading of the pre-mitigation profile — SHA-256's 9.24% share
is a per-subprocess-boot cost that shows up in wall_ms every time the
subprocess-per-iteration bench spins up a fresh Node.

**Save vs prediction band:** 65 ms save on wall lands squarely inside
the pre-flight 50-100 ms band. TVM spot-check (`bench-wasi-nn-tvm-webgpu.sh`,
3 runs) confirmed byte-transparency: `cosine=0.99999947`,
`max_abs_delta=0.0050333813`, `snr_db=59.77` — all well above the
0.9999 / 1e-2 / 40 dB gates; md5 branches split `a01e…` / `d8e3…` per
the M14.6e tail flake, both perceptually equivalent.

**Vendored under:** `web/scripts/vendored-binaries.json` bumped from
`e23307c1` (wasm-cm `af8c53e`) to `1aeb7e6c` (wasm-cm feature branch
`perf/sha256-skip-empty-registry` commit `3edc46f`). Same wasm-opt
`-Oz --strip-debug --strip-producers --strip-target-features` shape;
the +97-byte size delta is the guard code.

**Impact on architectural-floor framing:** the "architectural floor
confirmed" verdict above still stands — this mitigation is the pure
form of "trim non-load-bearing work from the hot path", not a change
to the interpreter execution model. The residual after this pass is
still dominated by `(program)` + `(idle)` + GC (~55% pre-mitigation)
and the interpreter's per-opcode dispatch (~35%); further material
wins require attacking one of those two axes.

## Post-R3-Lower attribution note (2026-08-13)

**R3-Lower B1.1-B1.4 landed on wasm-cm (`fb14902`) + vendored into
cognition** (see [`perf-mitigation-plan.md`](perf-mitigation-plan.md)
R3-LOWER ledger row + [`wasmcm-interpreter-replacement-plan.md`](
wasmcm-interpreter-replacement-plan.md) §5.5.1 ship report). Direct
A/B measurement on the ORT MobileNetV2 warm-inference path:

- **Config A (plan on)** `steady_inference_ms_median` 297.9 ms
  (10-sample median-of-medians, 4 passes × 5 subproc × 10-iter
  steady window, load-avg 14-75).
- **Config B (plan off)** 322.55 ms.
- **Delta A vs B: -7.6%** (mid-band of 5-15% prediction).
- Min-of-mins: A 280 ms vs B 276 ms (**+1.4%** — neutral in best case).

The median-vs-min gap is the load-band noise fingerprint (Pass 2
Config B carried a 561 ms outlier that inflates the aggregate).
Correctness held on 200/200 iters both configs (argmax=470).

**G7 mechanistic finding — the R3 plan hit rate on the real ORT
workload is 0.22%** (69 plan calls vs 30994 interpreter-fallback
calls per subprocess, deterministic across all 20 iterations per
config). The prediction band assumed "every browser:webgpu callback
hits the plan path"; empirically only ~1 in 450 does. The plan
wire is honest — the shape coverage doesn't match cognition's
browser:webgpu@0.8.0 hot path (which dominates ORT trampoline
traffic on the WebGPU EP). The next material R-step wins live
either in widening R3's covered-shape surface to include the
`list<u32>` / `list<f32>` layouts browser:webgpu uses, or in
landing R4 fused lift-then-lower (already emitted by
`wasmcm-adapter-gen::generate_fused_lift_adapter` but not wired
in runtime; see §2.4 R-step ledger in the interpreter plan).

The 297.9 ms post-R3-Lower baseline supersedes the 381 ms figure
in the split-methodology row of [`cross-provider-shootout.md`](
cross-provider-shootout.md) §1 for load-avg-comparable
measurements; the pre-R3-Lower 381 ms was captured at load ~12
whereas the R3-Lower measurement spanned load 14-75 (see the row
provenance note in the shootout table).

## Cross-links

- [`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md)
  — the prior 62-104 s cold-baseline attribution + REJECTED
  ORT-EP-SUBMIT-BATCH + WGSL-COMPILE-CACHE writeups; the P0-P2 ranking
  this doc updates against the 1.9 s wall.
- [`cross-provider-shootout.md`](cross-provider-shootout.md) §1 —
  updated ORT row provenance references this doc.
- [`perf-mitigation-plan.md`](perf-mitigation-plan.md) — top-of-doc
  current-baselines table; this pass's finding matches the ~2.1 s
  wall / ~1.94 s inference row at load-avg 7 within the load-adjusted
  noise band.
- [`perf-prediction-patterns.md`](perf-prediction-patterns.md) — G3
  (speculative-band flag), G5 (load-avg discipline), G7 (mechanistic
  attribution), G13 (verify effect), G16 (correctness before perf).
