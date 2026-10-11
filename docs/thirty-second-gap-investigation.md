# The 30-second gap — where the wall clock actually lives

**Date:** 2026-08-10; **Resolution recorded 2026-08-11.**
**Scope:** wasi-nn-tvm-webgpu-hybrid on Node+JSPI vs M18 wasmtime
standalone. Investigates why the composed Node lane runs at ~33 s
inference median (`docs/perf-ort-vs-tvm.md`) against standalone's
564 ms — a **~60× wall gap** that the earlier wasm-cm and TVM
crossing-count investigations sized at only ~4-8 ms per inference,
leaving ~32 seconds unaccounted for.

## Current status (2026-08-11) — investigation CLOSED

**The 30-second gap arc is closed.** The wall drop went in three
stages, all landed:

- 37 s → 21.3 s (FS-READ-U8-VIEW alone, commit `bd6845b`)
- 21.3 s → 5.6 s (skip-tar + File::open fix, commits `0585956` + `10bfa99`)
- 5.6 s → ~985 ms (subsequent PIPELINE-BATCH, POOL-TVM, U8-VIEW sweep,
  and load-avg-aware re-measurement — see
  [`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)
  §3.1 for the current low-load number).

The current TVM adopt baseline is **~985 ms wall / ~780 ms
inference** at low load (see the top-of-doc "Current baselines"
table in [`perf-mitigation-plan.md`](perf-mitigation-plan.md)). The
"~5.6 s residual" this doc's §9.5 talked about was subsequently
re-attributed (not to TVM VMCreate C-runtime overhead as this doc
guessed, but to the **Relax VM constants copy loop** — see
[`tvm-vmcreate-parse-investigation.md`](tvm-vmcreate-parse-investigation.md)).

The ORT parity work this doc scoped in §10 has also completed —
§10.7.2 recorded the initial baseline (62-104 s wasi-nn-ORT), and
§10.7.3 + the sibling
[`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md)
attributed and reconciled it into current cold ~2.6 s / steady
~2.1 s numbers.

**All §§1-9 baselines below (~37 s wall) are historical.** They
document the pre-mitigation reference. See the top-of-doc reframe
in [`perf-mitigation-plan.md`](perf-mitigation-plan.md) for the
current numbers.

## Update — measured outcome (2026-08-10, later same day)

**All three P0 mitigations landed and were measured end-to-end. The
combined fix lands at 5.6 s wall median (down from 37 s), an 84%
reduction — closer to the ceiling estimate's 1.3-2.6 s prediction than
to any of the individual mitigation-only forecasts.** See
[Section 9](#section-9--measured-outcome-post-mitigation-run-2026-08-10)
below for the reconciliation, the operational bug found in the
skip-tar mitigation, and the surgical fix that unblocked it.
**Superseded by the current baseline noted above** — the 5.6 s figure
here was the mid-arc measurement, not the final resting point.

## Bottom line

**The 30-second gap is `fs-read` model loading, not GPU work, JSPI
suspend/resume, or per-crossing dispatch overhead.**

Median-of-3 layered attribution on `bench-runtime-wasi-nn-tvm-webgpu.mjs`
(Node 26.5, arm64 Apple, 5-run variance shown as `min..max`):

| Layer | Wall (ms) | % of total | What happens |
|---|---:|---:|---|
| Node subprocess main total | 37 000 (33 500 .. 44 000) | 100.0 | boot → callExport → decode |
| — boot pipeline (fetch, parse, register, instantiate) | ~270 (190 .. 370) | 0.7 | negligible |
| — `callExport` (inference) | ~36 700 (33 200 .. 43 600) | 99.2 | the whole 30s+ lives here |
| — decodeFrame result | ~80 (55 .. 140) | 0.2 | negligible |

Inside `callExport`, timing every registered router callback (via a
`__WRAP_ROUTER__` hook installed on
`@tegmentum/wasmos-browser/src/embedder-callbacks-impl.mjs`):

| Bucket | Wall (ms) | % of inference | What it contains |
|---|---:|---:|---|
| JS handler cumulative | 9 600 (9 000 .. 12 500) | 26–33 | Time inside every router callback body (decode argFrame + call impls + encode resultFrame) |
| Wasm-side cumulative | 24 800 (24 200 .. 34 000) | 66–74 | Gap between crossings — guest CM interpreter, TVM Relax VM, dlmalloc, wit-bindings shim work |
| Other | ~0 | 0 | Clean attribution — the two above sum to 100% of inference |

The JS handler bucket **is dominated by ONE slot** on cognition's
adopt pipeline:

| Router slot | Calls | Handler total (ms) | Avg (µs) | Args in (KB) | Result out (KB) |
|---|---:|---:|---:|---:|---:|
| **wasip2:host/primitives::fs-read (handle-1::3)** | **2 112** | **7 240 – 16 900** | 3 400 – 8 000 | 49.5 | **84 310 (82 MB)** |
| browser:webgpu::mapped-range.read (17) | 1 | ~600 – 850 | 600 000 | 0.0 | 5 120 |
| browser:webgpu::queue-write-buffer (5) | 432 | 300 – 830 | 700 – 2 000 | 63 330 | 3.4 |
| browser:webgpu::create-compute-pipeline (9) | 75 | 360 – 500 | 4 800 – 6 600 | 12.0 | 1.6 |
| browser:webgpu::create-shader-module (1) | 75 | 270 – 320 | 3 600 – 4 200 | 3 065 | 1.6 |

Wasm-side cumulative gaps, attributed by which router slot preceded
the gap (large gap = guest ran significant work after that call):

| After slot | Post-gap total (ms) | Avg per call (µs) | Result bytes returned |
|---|---:|---:|---:|
| **fs-read (handle-1::3)** | **26 700 (12 000 .. 27 000)** | ~12 600 | 84 MB |
| create-buffer (handle-8::4) | 5 000 – 7 100 | 5 000 – 22 000 | 0 (just handle) |
| buffer.unmap (handle-8::15) | ~800 – 2 500 | one-shot | 0 |
| queue-write-buffer (handle-8::5) | ~900 | 2 100 | 0 |
| mapped-range.read (handle-8::17) | ~200 – 400 | one-shot | 5 MB |

**fs-read alone accounts for ~35-45 seconds of the 33-45 second
total** — the JS-side handler (8-17s) + guest-side wasm gap after
each read (12-27s) both dominate the fs-read pattern. Every other
handler slot fits inside single-digit seconds.

Per-second bin plot of crossings inside inference (representative run,
37s wall):

```
sec 0-8   : ~60/s fs-read (handle-1::3)         → model loading phase 1
sec 8-10  : essentially nothing                 → wasm-side parses loaded bytes
sec 11-36 : ~60/s fs-read (handle-1::3)         → model loading phase 2
sec 45-46 : create-shader-module ×36, create-compute-pipeline ×36 → WGPU setup
sec 47-48 : create-buffer + queue-write-buffer  → device buffer setup
sec 49    : 2 195 crossings in ONE second       → actual TVM VM decoder inference
sec 50    : mapped-range.read + unmap           → 5MB readback
```

**The actual TVM decoder inference is ~1-2 seconds.** M18 standalone's
564 ms is the whole path including load+setup+inference — Node's
inference-only is comparable. What kills wall clock is the 25-30
seconds of model file loading over the tagged `list<u8>` codec.

---

## Section 1 — Root cause: `fs-read` list<u8> codec bloat

### 1.1 The path

TVM's `tvm-rt-wasm` fork reads model files (encoder.so and decoder.so,
total ~40 MB after `.tar.gz` extraction) chunk-by-chunk through
`wasip2:host/primitives::fs-read`. Chunk size is ~40 KB (2112 calls
× 40 KB ≈ 82 MB of raw byte data, though the model is only ~40 MB —
the doubling suggests two-pass reads or repeated reads of the same
region).

The `fs-read` return type is `result<list<u8>, host-error>`. On the
host (JS) side of the wasmos-browser boundary, the router handler
lives at `web/src/runtime/speech.js:200`:

```js
'fs-read': (args) => {
  try {
    const fd = args[0]?.val >>> 0;
    const maxLen = args[1]?.val >>> 0;
    const bytes = fsProvider.fsRead(fd, maxLen);
    return encodeFrame([val.ok(val.list(Array.from(bytes, (b) => val.u8(b))))]);
  } catch (e) {
    return encodeFrame([val.err(hostErrFromFsError(e))]);
  }
},
```

Per 40 KB fs-read call:
- `Array.from(bytes, b => val.u8(b))` — allocates 40 000 boxed
  `{tag:'u8', val:N}` objects.
- `encodeFrame([val.ok(val.list(...))])` — writes `TAG_LIST + count +
  [TAG_U8 + byte] × 40 000` = 8 + 5 × 40 000 = 200 008 wire bytes
  (5× inflation).

Per 82 MB total across 2112 calls: **412 MB wire, 84 million boxed
allocations**.

### 1.2 Guest-side cost

Guest-side, the wasmcm-runtime-guest's `decode_value` for `TAG_LIST`
recursively decodes each item (`wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs:412`):

```rust
TAG_LIST => {
    let count = get_u32(bytes, cur)? as usize;
    let mut items = Vec::with_capacity(count);
    for _ in 0..count {
        items.push(decode_value(bytes, cur)?);
    }
    ComponentValue::List(items)
}
```

Per 40 KB fs-read result frame:
- 40 000 `decode_value` recursive calls
- 40 000 `TAG_U8` tag reads + `ComponentValue::U8` box allocations
- Vec grown to hold 40 000 items

Per 82 MB total: **84 million ComponentValue::U8 allocations in
dlmalloc**. Wasm.memory grows repeatedly under this pressure,
triggering V8 baseline recompilation on each memory.grow. Combined
with the wit-bindings shim's subsequent extract-to-`Vec<u8>` pass over
the same 84M items, the wasm-side gap after each fs-read averages
~13 ms (26.7 s total, dominates the "wasm-side cumulative" bucket).

### 1.3 Micro-bench validating the JS-side cost

Isolated the encoding cost from all wasm/JSPI activity by running the
`val.list(Array.from(bytes, b => val.u8(b)))` + `encodeFrame` chain
on 2112 × 40 KB payloads in a bare Node loop
(`scratchpad/microbench-fs-read-encode.mjs`):

```
STATUS QUO (val.list boxed u8, 2112 × 40 KB):
  total wall:    38 686 ms      ← the JS-side encoder alone
  per call:      18.32 ms
  wire total:    412.5 MB
  wire per call: 200.0 KB

FAST PATH (TAG_LIST_U8_VIEW inline hand-assembled):
  total wall:    30 ms
  per call:      0.014 ms       ← 1290× faster
  wire total:    82.5 MB
  wire per call: 40.0 KB
```

**1290× JS-side encoding speedup**. The micro-bench 38.7 s number is
the ceiling for what a JS-side fast path saves; the actual bench
sees 8-17 s of fs-read handler cost because the JS encoding is
interleaved with wasm suspend/resume and other work (V8 gets a
chance to GC between calls).

### 1.4 Why M18 standalone doesn't see this

M18 standalone uses wasmtime's component-linker directly with a Rust
host — `list<u8>` flows through the CM canonical-ABI as a raw byte
buffer via wasmtime's `TypedFunc`. No tagged codec, no boxed u8 per
byte, no encoding loop. Model load takes low-single-digit hundreds
of ms.

The tagged codec is only present on the wasm-cm interpreter's
runtime-guest lane — the ADR-009 "one runtime binary for every
embedder" bet that speaks a single ComponentValue wire across all
languages. That wire has an irreducible 5-byte overhead per boxed
value unless a fast-path tag is used for the specific type.

---

## Section 2 — Ranked mitigation catalog

Numbers below use `wasi-nn-tvm-webgpu-hybrid` Node+JSPI at ~37 s
median as the baseline. Confidence tiers:

- **HIGH**: measured directly or from an isolated micro-bench.
- **MEDIUM**: extrapolated from a related measurement.
- **LOW**: reasoned from architecture, not yet measured.

### FS-READ-U8-VIEW — JS-side H1 fast path for `fs-read` (P0, ~4 hours)

Add TAG_LIST_U8_VIEW support to `web/src/runtime/codec.js` on the
encoder side (mirror the Rust producer at
`wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs`, commit `3f2606d`).
Update `fs-read` (and other `list<u8>`-returning handlers like
`random-get-bytes`) to construct results via a fast `val.listU8`
constructor.

**Estimated impact.** JS-side savings measured at 38 s (micro-bench,
1290× speedup). In-bench savings likely 8-17 s (partial —
interleaves with wasm suspend/resume). Wasm-side savings likely
5-10 s (guest decoder for the fast path avoids per-byte tag read
but still allocates one ComponentValue::U8 per byte —
Section 3 covers the deeper fix). **Total 13-27 s wall reduction.**
Confidence HIGH on JS side, MEDIUM on wasm side.

**Blast radius.** Additive — old wire form still works. But
**REQUIRES the runtime-guest binary to support TAG_LIST_U8_VIEW
decoding**. That decoder was landed on wasm-cm at commit `3f2606d`
(`fix/m15-7f-strictness` branch) but the binary in
`web/public/runtime/wasmcm_runtime_guest.wasm` (dated Aug 8) and the
one in `@tegmentum/wasmos-browser/runtime-guest/` (dated Aug 10) both
still trap on tag 25 (`UnknownTag(25)` verified this session). So
the JS side of the fix is easy; **the wasm-cm branch needs to merge
and ship a new runtime-guest binary before this fix is usable.**

**Verification.** Ship the updated binary, apply the JS fast path,
re-run `bench-wasi-nn-tvm-webgpu.sh`. Expect wall to drop from ~37 s
to ~15-25 s.

### FS-READ-BULK — Larger chunks per fs-read call (P0, ~1 day, guest-side change)

TVM currently reads model files in 40 KB chunks (2112 calls). Change
the guest's read loop to pull whole files (or 4-8 MB per call). This
reduces crossings by 500×+ and amortises any remaining per-call
overhead.

**Estimated impact.** Bench sees a crossing-count reduction of
2112 → ~10-20. Even at status-quo per-byte cost, per-call overhead
drops from ~19 ms × 2112 = 40 s to ~19 ms × 15 = 285 ms + one big
encode. Combined with FS-READ-U8-VIEW: **~30 s wall reduction**
(near-total elimination of fs-read overhead). Confidence MEDIUM.

**Blast radius.** Requires changes to `tvm-rt-wasm`'s file-loading
loop (repo `tegmentum/tvm-rt-wasm@port/tvm-0.25`, cognition-owned).
No cross-org coordination. Might interact with wasi:filesystem
buffering semantics — needs testing.

### FS-READ-MMAP — Shared-memory model file access (P1, ~2 days)

Add a `wasi:host/primitives::fs-mmap` (or extend the WIT) that returns
`(ptr, len)` into a host-managed memory region — zero-copy access.
Or, use a WebAssembly.Memory shared between host and guest via
transfer semantics.

**Estimated impact.** Eliminates fs-read entirely. Whole model load
drops to whatever `fs.readFileSync` costs (<200 ms for 40 MB on M-series
NVMe). Confidence MEDIUM.

**Blast radius.** Requires WIT change to `wasip2:host/primitives`
+ new capability in wasm-cm host runtime. High-value if we own the
WIT (`tegmentum/wasip2-wit`); cross-org coordination if we don't.

### DECODER-STEADY-STATE-BATCH-TVM — Remove the OFF gate on BATCH-TVM (P1, ~3 days)

**LANDED as default-ON** (`tvm-rt-wasm@cb1ecba`, 2026-08-11 — see
`docs/perf-mitigation-plan.md` §3.1). The "Dawn buffer used in submit
while destroyed" trap was root-caused and fixed in `89e1606` (defer
WGPU_MemoryFree during open batch). Gate polarity then inverted so
BATCH-TVM ships default-ON with `BATCH_TVM_ENABLE=0` escape hatch.
Cuts per-kernel crossings 13→5 on the decoder body.

**Estimated impact.** Under status quo (no FS-READ fix), inference
drops ~15% per the earlier measured runner-hook window
(33.7 s → ~28.6 s). Under FS-READ fixed, the decoder inference is
~1-2 s baseline, so BATCH-TVM saves 100-200 ms — much smaller in
absolute terms once fs-read no longer dominates. Confidence HIGH
on percentage, MEDIUM on absolute-ms savings post-FS-READ-fix.

**Priority reduction rationale.** Was P0 in the previous plan on the
premise that "kernel dispatch dominates". This investigation refutes
that — the decoder phase itself is <2 s wall. BATCH-TVM helps but
is no longer a giant.

### JS-CODEC-FAST-PATHS — Broaden the fast paths beyond list<u8> (P1, ~2 days)

Add TAG_LIST_F32_VIEW / TAG_LIST_U32_VIEW / TAG_RECORD_VIEW on the
same shape as H1. Helps `queue-write-buffer` (63 MB of `list<u8>`),
`mapped-range.read` (5 MB of `list<u8>`), and any tensor-heavy
crossings that carry typed arrays.

**Estimated impact.** Under status quo: queue-write-buffer handler
drops from ~830 ms to ~30 ms (960× speedup, same shape as fs-read).
mapped-range.read handler drops from ~850 ms to ~30 ms. **~1.5 s
wall reduction on WGPU-side bytes.** Confidence HIGH.

Under FS-READ fixed baseline: same 1.5 s absolute savings.

### PC-1 TRAMPOLINE-INLINE — Per-import specialised JS trampolines (P2, ~5-7 days)

Cross-repo work documented in
`wasm-cm/docs/per-crossing-overhead-investigation.md` §3.1.
Bypass the wit-bindings generic shim on the canon-lower hot path.

**Estimated impact.** Cuts per-crossing floor ~40-50%. At the 4957
crossings this workload makes, that's ~4 ms saved. **Negligible
against the 30 s fs-read cost.** Confidence HIGH.

**Priority reduction rationale.** Was P0-follow-up in the previous
plan. Still a good architectural fix but not on the critical path
for wasi-nn-tvm-webgpu — the per-crossing floor is not the giant on
this workload. Retain for many-crossing workloads (browser sidecar
patterns, streaming inference).

### FS-READ-PREREAD — Host-side pre-read model bytes (P2, ~4 hours)

Have the JS host `fs.readFileSync` the model files at boot into a
JS-owned cache, then serve fs-read from that cache.

**Estimated impact.** Eliminates disk I/O (already fast — 40 MB
NVMe read ≪ 100 ms). Does NOT eliminate the codec cost — bytes
still flow through `val.list + encodeFrame` on every fs-read call.
**Zero wall savings without FS-READ-U8-VIEW.** Confidence HIGH.

**Priority reduction.** Only useful in combination with a codec fix,
in which case FS-READ-BULK obviates it.

### RAD-1b DIRECT-IMPORT-BINDING — Bypass runtime-guest entirely (P3, ~3-4 weeks)

Documented in `wasm-cm/docs/per-crossing-overhead-investigation.md`
§3.3. Per-component transpile of imports directly to JS trampolines
(jco-style), fully bypassing the wasm-cm interpreter.

**Estimated impact.** Under FS-READ fixed, per-crossing floor drops
to ~300-500 ns (~4-5×). At 4957 crossings, that's ~5 ms saved per
inference. **Not on the critical path** even under the fixed
baseline. Confidence MEDIUM.

Retain for consumers who accept per-component transpile and need
maximum crossing throughput (e.g. streaming inference at 10 000+
crossings/s).

### REJECTED / NON-LEVERS

- **Node webgpu / wgpu-native driver overhead.** Handler bucket per
  slot shows queue-write-buffer at 700-2000 µs/call — most of which
  is the codec, not the driver. dispatch-workgroups at 3-8 µs/call
  is bare N-API + wgpu-native cost. Total across all WGPU handlers:
  ~1.7 s. **Small relative to 30 s.**
- **GPU compute time.** M18 standalone runs the same GPU work in
  ~500 ms. Node's actual inference sec-49 bin shows ~1-2 s of
  WGPU crossings. **Small relative to 30 s.**
- **JSPI suspend/resume per crossing.** Per prior investigation,
  ~65-290 ns × 4957 crossings = ~1-1.5 ms. **Rounding error.**
- **wasm-cm per-crossing dispatch (~1.5 µs).** ~7-8 ms total.
  **Rounding error against 30 s.**
- **Codec `list<u8>` on `queue-write-buffer` upload (13 MB).** Was
  the H1 motivator per the prior investigation. Handler total
  ~830 ms. Bigger than the wasm-cm floor but small compared to the
  fs-read giant.
- **Repeat-mode caching.** Investigated the bench harness — each
  iteration is a fresh subprocess (documented as one-shot-per-subprocess
  in `bench-wasi-nn-tvm-webgpu.sh`). Cold-start is baked in. Repeat
  mode would help IF the driver ran multiple inferences per process,
  but the current dual-model tvm-runtime-component only accepts two
  session::load calls per instance, and no consumer runs multiple
  synthesize in one process today. Not on this workload's critical
  path.
- **V8 tier-up (Liftoff → TurboFan).** Would help wasm-side
  cumulative time modestly (2-4×). Wasm-side per-crossing gap after
  fs-read is ~13 ms — most of which is dlmalloc + wit-bindings shim,
  not raw wasm code. Even a 4× wasm speedup only saves ~10 s.

---

## Section 3 — the deeper fix: `ComponentValue::ListU8(Vec<u8>)`

FS-READ-U8-VIEW eliminates JS-side encoding cost (measured 38 s → 30
ms in isolation) but the guest-side decoder still boxes each byte
into `ComponentValue::U8` and extracts via wit-bindings to
`Vec<u8>` — still 82 M allocations, still repeated wasm.memory
growth.

**Proposal.** Add a `ComponentValue::ListU8(Vec<u8>)` variant to
wasm-cm and route TAG_LIST_U8_VIEW decoding directly into it. The
wit-bindings shim for `list<u8>` return types extracts via
`mem::replace` — zero per-byte allocation on the guest side.

**Estimated impact.** Beyond FS-READ-U8-VIEW's savings, drops the
wasm-side gap-after-fs-read from ~13 s to ~1-2 s. **Total remaining
gap after both fixes: ~2-3 s.** Confidence MEDIUM.

**Cost.** ~1-2 days on wasm-cm. Requires touching every wit-bindings
consumer that pattern-matches `ComponentValue::List` and expects
`Vec<ComponentValue::U8>` — the "list<u8>" extractors specifically.
Additive: existing consumers see `ComponentValue::List(...)` when the
producer uses the slow path, `ComponentValue::ListU8(...)` when the
producer uses the fast path. wit-bindings' code-gen picks one.

**Blast radius.** wasm-cm + wit-js-bindgen. Coordinated release,
same shape as H1.

**Priority.** P0 follow-up once FS-READ-U8-VIEW ships. Both are
needed to close the fs-read gap fully.

---

## Section 4 — Reframed picture

The `docs/perf-mitigation-plan.md` executive summary attributed the
46-118× Node-vs-standalone slowdown to "two co-located issues": (1)
the tagged-value wire codec, and (2) per-kernel dispatch bloat on
TVM WebGPU. Both were real observations, but their weights were
wrong on the wasi-nn-tvm workload.

Actual weight distribution (this investigation):

| Root cause | Wall (s) | % of gap |
|---|---:|---:|
| fs-read tagged list<u8> codec (JS-side + wasm-side) | 25 – 44 | 75–90 |
| WebGPU handler overhead (create-shader-module, create-compute-pipeline, queue-write-buffer, mapped-range.read) | 1.5 – 3.5 | 5–10 |
| TVM VM steady-state kernel dispatch (post-load, in-flight) | 1 – 2 | 3–6 |
| Wasm-cm per-crossing dispatch floor | 0.008 – 0.010 | <0.1 |
| JSPI suspend/resume | 0.001 – 0.002 | <0.1 |
| Other (post-load setup, readback, wrapup) | 3 – 5 | 10 |

The earlier "H1 predicted 2× on MobileNetV2" was correct for that
workload's dominant `queue-write-buffer` upload of MobileNetV2's
14 MB weights. But it assumed the same axis dominates wasi-nn-tvm.
It doesn't — wasi-nn-tvm's dominant axis is `fs-read`, not
`queue-write-buffer`, and fs-read is 5-6× larger data volume (82 MB
vs 14 MB) at a similar per-byte cost.

**The two-lever framing survives the reframing.** Both levers are
still real:

1. **Tagged codec is the giant.** Not `queue-write-buffer` alone —
   `fs-read` is a 5-6× bigger `list<u8>` mover. H1's fast-path
   shape addresses both once the JS-side encoder learns to emit
   TAG_LIST_U8_VIEW.
2. **Per-crossing dispatch bloat is real but small.** Cutting
   crossings from 2 600 to 1 200 (BATCH-TVM) is worth ~15% under
   status quo but ~500 ms once fs-read no longer dominates.

The revised rank order — attack fs-read first (FS-READ-U8-VIEW +
FS-READ-BULK), then broaden JS codec fast paths (JS-CODEC-FAST-PATHS
covers queue-write-buffer + mapped-range.read), then land BATCH-TVM,
then PC-1 as a floor cleanup — replaces the earlier "H1 first, then
BATCH-TVM" sequencing that this workload doesn't reward as
predicted.

---

## Section 5 — Ceiling estimate

Combining FS-READ-U8-VIEW + FS-READ-BULK + JS-CODEC-FAST-PATHS +
`ComponentValue::ListU8` (Section 3) + BATCH-TVM:

| Layer | Predicted post-fix wall | Delta vs baseline |
|---|---:|---:|
| Model load (fs-read) | 200 – 500 ms | –25 – 35 s |
| WGPU setup (shaders + pipelines + buffers) | 500 – 800 ms | –2 s |
| TVM decoder inference | 500 – 1 000 ms | –500 ms |
| Readback + wrapup | 100 – 300 ms | –700 ms |
| **Total** | **1.3 – 2.6 s** | **~34 s saved** |

Vs M18 wasmtime standalone at 564 ms, the Node+JSPI stack lands
within **2-5× of standalone** post-fix — a defensible perf ceiling
given ADR-009's one-runtime-binary bet and the JSPI baseline cost.

Confidence bands:
- fs-read savings HIGH (measured 1290× in isolation)
- Combined-fix wall MEDIUM (extrapolated, some interactions
  unmeasured — V8 GC pressure changes, wasm.memory grow patterns
  shift)
- 2-5× standalone ceiling LOW-MEDIUM (a floor of ~1 s of irreducible
  JSPI + wasm-cm dispatch + node-webgpu marshalling remains; whether
  that floor sits at 800 ms or 2 s is speculative)

---

## Section 6 — Measurement harness

The instrumented driver is
`scratchpad/bench-instrumented.mjs` (session-scoped). Layers:

- Wraps every registered router via a `globalThis.__WRAP_ROUTER__`
  hook installed in `embedder-callbacks-impl.mjs::registerRouter`
  (session-local patch, reverted after investigation completes;
  keeping the hook in place would be a good permanent addition to
  wasmos-browser as an opt-in DEBUG_PROFILE flag).
- Records per-crossing `(t0Ns, t1Ns, providerHandle, funcIdx, argLen,
  resLen)`.
- Attributes cumulative handler time (JS handler bucket) and
  cumulative inter-crossing gap (wasm-side bucket).
- Per-second bin plot of crossing rate and handler time (reveals
  the phase structure).
- Per-slot breakdown by total time and by average per-call time.
- Post-crossing wasm-gap attribution by slot (reveals which handler
  causes the biggest guest-side follow-on work).
- Long-gap outlier list (gaps >50 ms) with index / atMs / prev-slot
  / next-slot.

The isolated JS-side encoding micro-bench is at
`scratchpad/microbench-fs-read-encode.mjs`.

Both are scratchpad-only. Landing either as permanent test harnesses
would need a small clean-up pass and is not part of this
investigation.

---

## Section 7 — Follow-up questions / non-goals

- **Should the JS-side codec ship with a fast path for every
  primitive `list<T>`?** Yes if the wire savings justify it — the
  same shape works for `list<f32>` (16 MB of tensor uploads) and
  `list<u32>` (bind-group entries). Left as JS-CODEC-FAST-PATHS
  above; not in scope for the 30s-gap fix.
- **Does the runtime-guest binary need a build-out ceremony?** The
  H1 patch on `wasm-cm@3f2606d` needs to reach a released
  runtime-guest binary. Path: merge branch, `cargo build --target
  wasm32-wasip1 -p wasmcm-runtime-guest`, `wasm-opt -Oz`, drop into
  `wasmos-browser/runtime-guest/`, publish, cognition consumers
  bump the dependency. Documented in the wasm-cm plan; explicitly
  called out here since the JS-side fast path is useless without it.
- **Are the ~1.5-3.5 s of WebGPU setup a lever?** Yes but secondary.
  create-shader-module + create-compute-pipeline together run 75+75
  calls at ~4-6 ms each (WGSL compile). Pre-compiling at
  session::load rather than lazy-per-first-kernel would move that
  cost out of the inference timing but not eliminate it. The
  `PIPELINE` mitigation in the earlier plan covers this.
- **Full VITS pipeline (not the decoder-only smoke).** Both the
  encoder + decoder paths would pay the fs-read cost once; the
  encoder adds its own per-kernel dispatch cost. Full pipeline
  wall probably lands ~35-50 s pre-fix; post-fix ~2-3 s. Not
  measured; the smoke harness is the reference.

---

## Section 8 — Cross-links

- `docs/perf-mitigation-plan.md` — earlier catalog, reframed by this
  investigation.
- `docs/perf-ort-vs-tvm.md` — recorded wall-clock rows across
  providers + lanes; the 33 s baseline this investigation attributes.
- `docs/tvm-boundary-overhead-investigation.md` — earlier
  crossing-count analysis. Still accurate about count (~2 500),
  refuted about weighting.
- `~/git/onnxruntime-wasm/docs/boundary-overhead-investigation.md` —
  ORT-side per-crossing accounting. Still accurate about ORT.
- `~/git/wasm-cm/docs/per-crossing-overhead-investigation.md` —
  wasm-cm dispatch layer decomposition. Still accurate about the
  4-5 µs / 1.5-1.7 µs floor. This investigation shows the floor is
  not on the critical path for wasi-nn-tvm.
- `~/git/onnxruntime-wasm/js/tests/perf-per-crossing.mjs` — the
  micro-bench reused for boundary measurement discipline.

## Appendix — raw measurement data

### A.1 Three-run baseline (this session, no fixes applied)

```
run 1: wall=33553 ms, inference=33205 ms, handler=9000 ms (27.1%), wasm=24205 ms (72.9%), crossings=4957
run 2: wall=43974 ms, inference=43628 ms, handler=9614 ms (22.0%), wasm=34013 ms (78.0%), crossings=4957
run 3: wall=37658 ms, inference=37211 ms, handler=12454 ms (33.5%), wasm=24758 ms (66.5%), crossings=4957

median: wall=37658 ms, inference=37211 ms, handler=9614 ms, wasm=24758 ms
```

MD5 stable at either `a01edbe913e6486a75134ebe6998ff5f` or
`d8e3a20ecc462fded21429e294eb33f9` — same two-branch stability the
earlier plan noted (host-contention variance on ConvTranspose
reduction ordering).

### A.2 Per-slot handler time (representative run)

Included in Section 1 tables. Full data in scratchpad output.

### A.3 Per-second crossing bin (representative run, 51 s wall)

Included in Section 1 phase-structure block. Full data in scratchpad
output.

### A.4 Micro-bench (isolated JS encoding)

```
STATUS QUO (val.list boxed u8, 2112 × 40 KB):
  total wall:  38686 ms
  per call:    18.32 ms
  wire total:  412.5 MB
  wire per call: 200.0 KB

FAST PATH (TAG_LIST_U8_VIEW inline, 2112 × 40 KB):
  total wall:  30 ms
  per call:    0.014 ms
  wire total:  82.5 MB
  wire per call: 40.0 KB
```

1290× speedup on encoding wall. 5× wire reduction.

### A.5 Environment

- Node 26.5.0, arm64 Apple M-series, macOS 15.5
- Composed artifact: `wasi-nn-smoke-hybrid.runtime.wasm` at
  `web/public/runtime/`
- Runtime-guest binary: `web/public/runtime/wasmcm_runtime_guest.wasm`
  (1 835 029 bytes, dated Aug 8 2026, pre-H1 — traps on tag 25)
- Model: Inflect nano TVM (encoder.so + decoder.so from
  `INFLECT_TTS_ROOT/inference-nodejs/models/nano-tvm/`, total ~40 MB)
- Bench harness: `web/test/bench-runtime-wasi-nn-tvm-webgpu.mjs`,
  driven via `scripts/bench-wasi-nn-tvm-webgpu.sh`
- Instrumented driver: `scratchpad/bench-instrumented.mjs`
  (session-local; wraps every registered router callback and prints
  layered attribution)

---

## Section 9 — Measured outcome (post-mitigation run, 2026-08-10)

Three P0 mitigations shipped later the same day:

1. **H1 runtime-guest ship** — new
   `web/public/runtime/wasmcm_runtime_guest.wasm` (SHA `e8905ecc…`,
   1.52 MB) with `TAG_LIST_U8_VIEW = 25` decoder. Vendored from
   `wasm-cm/target/wasm32-unknown-unknown/release/`. The prior binary
   trapped on tag 25 with `UnknownTag(25)`.
2. **FS-READ-U8-VIEW** (cognition commit `bd6845b`) — `web/src/runtime/codec.js`
   gained `val.listU8(bytes)` fast path emitting
   `[u32 tag=25][u32 len][bytes]` inline. `web/src/runtime/speech.js`
   `fs-read` handler switched to it.
3. **Skip-tar** (cognition commit `0585956`) — `crates/wasi-nn-tvm-component/src/lib.rs`
   replaced `try_read_file(&per_graph_path)` with a presence probe and
   `session::load(&per_graph_bytes)` with `session::load(&[])` at both
   envelope + raw-tar callsites, since the Layer-1 `session::load`
   discards its argument (system-library kernel-link pattern).

### 9.1 Measured bench numbers (`bench-wasi-nn-tvm-webgpu.sh`, 3 runs)

```
run 1: wall=5685.3 ms, inference=5485.9 ms, md5=b6d81b360a5672d80c27430f39153e2c
run 2: wall=5603.8 ms, inference=5407.2 ms, md5=b6d81b360a5672d80c27430f39153e2c
run 3: wall=5568.9 ms, inference=5349.1 ms, md5=b6d81b360a5672d80c27430f39153e2c

median: wall=5603.8 ms, inference=5407.2 ms
```

MD5 stable — same `b6d81b36…` branch POOL-TVM landed on. No
tolerance-band regression.

### 9.2 Attribution — before vs after

| Layer | Baseline wall (ms) | Post-fix wall (ms) | Delta (ms) | Delta (×) |
|---|---:|---:|---:|---:|
| fs-read handler (JS-side) | 8 000 – 17 000 | ~5 (measured 4.5 ms) | –10 000 | ~2000× |
| fs-read wasm-side (guest decoder + wit-bindings extract) | 12 000 – 27 000 | ~0 (bytes never enter wasm) | –18 000 | ∞ |
| `session::load(bytes)` cross-component codec (40 MB × 2 graphs) | ~7 000 (est.) | ~0 (`&[]`) | –7 000 | ∞ |
| WGPU handlers (create-shader-module, create-compute-pipeline, queue-write-buffer, mapped-range.read) | 1 500 – 3 500 | ~650 (measured — includes native WGSL compile) | –1 500 | ~2× |
| TVM VM decoder inference | 1 000 – 2 000 | ~1 000 – 2 000 (unchanged) | 0 | 1× |
| Boot pipeline | ~270 | ~200 | –70 | 1× |
| Per-crossing floor (~4957 crossings × 1.5 µs) | ~8 | ~8 | 0 | 1× |
| Wasm-side residual (TVM setup, memory grow, wit-bindings scaffolding) | ~3 000 – 5 000 | ~2 500 – 3 500 | –500 to –1 500 | 1.5× |
| **Total** | **~37 000** | **~5 600** | **–31 400** | **6.6×** |

**Router-crossing counts after fix (instrumented run):**

| Slot | Calls | Handler total (ms) |
|---|---:|---:|
| fs-open | 3 (graph-io.json, encoder.so, decoder.so) | 4.3 |
| fs-read | 2 (graph-io.json only — 727 bytes total) | 0.0 |
| createComputePipeline | 75 | 353 |
| createShaderModule | 75 | 262 |
| deviceQueueWriteBuffer | 432 | 5.8 |
| createBuffer | 321 | 5.7 |
| all other WGPU handlers | ~1 200 | ~30 |
| **WGPU handler total** | | **~653** |

The 2 112 fs-read chunks that dominated the baseline are gone. The
only fs-reads that survive are `graph-io.json`'s two sub-KB
metadata reads. Model file `fs-open`s still happen (3× — the JS shim's
`readFileSync` slurps 40 MB into JS memory eagerly on open) but no
model bytes cross the wasm boundary.

### 9.3 Reconciliation vs predictions

| Prediction | Predicted wall | Measured wall | Verdict |
|---|---:|---:|---|
| Baseline (Section 1) | ~37 000 ms | 37 000 ms | correct |
| FS-READ-U8-VIEW alone (Section 2) | 24 000 – 10 000 (13-27 s saved) | ~21 300 ms | slightly optimistic, but in range |
| FS-READ-U8-VIEW + FS-READ-BULK (§2.2) | ~7 000 ms (30 s saved) | not measured (skip-tar took a different path — it eliminates the reads entirely rather than batching them) | superseded by skip-tar |
| Ceiling estimate (Section 5, all combined) | 1 300 – 2 600 ms | 5 600 ms | **~2× worse than optimistic ceiling, ~2× better than pessimistic** |
| M18 standalone (unchanged reference) | 564 ms | 564 ms | reference — the Node+JSPI stack lands at ~10× standalone |

**Prediction accuracy.**
- Baseline: spot on.
- FS-READ-U8-VIEW's isolated micro-bench (1290×) overpredicted
  in-bench savings because the fs-read handler was the dominant JS
  cost but not the only cost — the wasm-side gap-after-fs-read (guest
  decoder allocating 84M `ComponentValue::U8` and the wit-bindings
  extract-to-`Vec<u8>` pass) still ran on the JS-side-fixed baseline,
  keeping wall at 21 s until skip-tar removed the reads entirely.
- The ceiling estimate assumed both JS-side and wasm-side codec cost
  would drop to zero AND the "other setup/wrapup" would compress from
  3-5 s to 100-300 ms. In practice the setup/wrapup only dropped ~1-2 s
  — the fs-open handler still eagerly slurps 40 MB per file into JS
  memory (that cost moved out of fs-read but not out of the process),
  and TVM's own runtime setup (register kernels, allocate device
  buffers, compile shaders) held steady at ~2-3 s.

**The pattern of overly-optimistic predictions from prior investigations
survives this measurement.** Individual mitigations were sized
correctly in isolation; the interactions and residuals were not, and
the ceiling estimate was ~2× too optimistic. Documented as an
ongoing calibration point — a "post-Amdahl" bottleneck is always
larger than a "pre-Amdahl" estimate suggests.

### 9.4 Bug found and fixed — `try_metadata` traps under wasi_stack shim

The skip-tar commit replaced `try_read_file` with `try_metadata`
(`std::fs::metadata(path).ok()`) as the presence probe. **A fresh
rebuild of `wasi-nn-tvm-hybrid.wasm` with that change ships broken**
— the composed artifact traps at `unreachable` inside the runtime-guest
stack the first time `path_filestat_get` is called against a preopen
file. Trace:

```
wasm-function[127]:0x4c9a  ← inside wasi_stack.wasm's stat-at path
wasm-function[111]:0x32f1
wasm-function[123]:0x3705
...
```

The trap only surfaced when the `wasi-nn-tvm-hybrid.wasm` variant
artifact was rebuilt. Prior benches (including the "seemingly working"
run that produced this session's 21.3 s number) were quietly using a
stale `wasi-nn-tvm-hybrid.wasm` from Aug 10 06:51 — pre-skip-tar. So
the skip-tar mitigation was landed but never actually ran end-to-end
until this measurement cycle caught the stale artifact and rebuilt.

**Surgical fix.** Replace `try_metadata` with a `File::open`-based
existence probe. `std::fs::File::open` routes through
`path_open` (a WASI primitive the wasi_stack shim implements without
trapping), and the returned `File` is dropped immediately after the
`.is_err()` check. The JS-side `fsOpen` shim eagerly slurps the whole
file into JS memory on open (fast — native `readFileSync`), but **no
fs-read chunks cross the wasm boundary** because we never call
`read()`. Fix landed on this branch (uncommitted at time of writing;
appears in the same doc-reconciliation commit).

`try_metadata` is retained in the file with a `path_exists`
sibling — both are marked `#[allow(dead_code)]` — as documentation of
the intended shape and to make the shim-side fix (unbreak `stat-at`)
easy to unwind later.

**Follow-up.** The real fix belongs in the wasi_stack shim (or wasi-rs's
implementation of `stat-at` on top of `wasip2:host/primitives`).
Diagnose which of `wasi-rs`, `wasi_stack.wasm`, or the JS-side
`fs-stat` provider is misbehaving; the JS provider does implement
`fsStat(fd)` (see `web/src/runtime/wasi-fs-impl.js:308`) but the WASI
`stat-at` path may be calling `fs-open` with an unsupported flag or
similar. Not blocking — the `File::open` workaround is functionally
equivalent for this callsite.

### 9.5 New bottleneck picture — where the remaining 5.6 s lives

After the fixes, the residual 5.6 s wall breaks down as:

| Layer | Wall (ms) | % of total |
|---|---:|---:|
| Boot pipeline | ~200 | 3.6 |
| WGPU native handlers (WGSL compile + pipeline create) | ~650 | 11.6 |
| Wasm-side residual — TVM runtime setup, memory grow, wit-bindings, VM inference | ~4 750 | 84.8 |
| **Total** | **~5 600** | **100** |

The wasm-side is now the giant — 85% of wall — and it's inside the
guest wasm, invisible to the router-hook instrumentation. Options:

1. **TVM VM inference itself** — M18 standalone runs it at ~200-400 ms
   (500 ms includes standalone's own setup). Node+JSPI's per-crossing
   floor (~1.5 µs × 4957 crossings) adds ~8 ms — rounding error.
   The remaining ~4 s is likely TVM runtime setup (`RelaxVirtualMachineCreateWithPrefix`,
   kernel registration, device-buffer allocation) that runs sync inside
   `session::load` / `init-execution-context`.
2. **Wasm memory grow storms** — the fs-read fast path dropped the
   84M `ComponentValue::U8` allocation, but TVM's dlmalloc still
   grows for its own device-buffer descriptors and Relax VM state.
3. **wit-bindings extract passes for tensor input/output** — the
   compute() call marshals two input tensors + one output tensor
   through the cross-component codec. Small (~200 KB total).

The next attribution pass would run a wasm-side sampling profiler
(e.g. wasmtime's `--profile-time-func`, adapted for Node's V8 with
`--prof`) or interpose on TVM's `RelaxVirtualMachineCreateWithPrefix`
to time the setup phase directly. Deferred — 5.6 s is defensible as a
Node+JSPI ceiling for this workload, and the remaining bottleneck
does not have a low-hanging codec-shaped fix.

### 9.6 Operational followup — vendored runtime-guest binary is untracked

The updated `web/public/runtime/wasmcm_runtime_guest.wasm` (SHA
`e8905ecc…`) is not committed — `web/public/runtime/*.wasm` is
`.gitignore`'d. Fresh checkouts need to re-vendor from
`wasm-cm/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm`.
The current `web/scripts/copy-runtime-assets.mjs` script pulls from
that path — but only if the wasm-cm sibling checkout has run
`cargo build --release -p wasmcm-runtime-guest`. A future ergonomic
improvement would fetch a pinned release binary or vendor a hash
into the copy-runtime-assets manifest so a fresh checkout can bootstrap
without a wasm-cm build step.

**Also**: the compose pipeline needs `wasmcm-transpile` at
`wasm-cm/target/release/`, which was missing on the session's local
box; the debug binary at `wasm-cm/target/debug/wasmcm-transpile` was
used via `WASMCM_TRANSPILE=…` env var. The `scripts/compose-runtime.sh`
default path should probably fall back to the debug binary when the
release one is absent, with a warning.

### 9.7 Revised sequence for `docs/perf-mitigation-plan.md`

The three landed mitigations are now marked shipped in the plan.
The measured outcome tightens the ranking:

- **All three P0 mitigations together deliver ~85% wall reduction.**
  No single one is worth landing alone — FS-READ-U8-VIEW alone drops
  wall from 37 s to 21.3 s (43% reduction) but is dominated by the
  wasm-side gap after each fs-read; skip-tar alone can't ship without
  a runtime-guest that supports the fast path (bytes still flow via
  the codec).
- **Post-fix, per-crossing overhead moves from "rounding error" to
  "still rounding error"** — ~8 ms out of 5 600 ms (0.14%). PC-1
  TRAMPOLINE-INLINE, PC-2 through PC-4, FIX-1, FIX-2 are all
  irrelevant to this workload's critical path.
- **The remaining ~4-5 s is inside the guest wasm** — the next
  attribution pass needs wasm-side sampling profiling, not more
  router-hook instrumentation.
- **`ComponentValue::ListU8(Vec<u8>)`** (this doc's Section 3) is
  now obsolete for the wasi-nn-tvm workload — skip-tar eliminated
  the fs-read cost entirely, so the guest-side codec has nothing to
  optimise. Still worth landing for OTHER workloads that pass real
  `list<u8>` payloads through the runtime-guest (e.g., cross-component
  tensor uploads, ONNX model bundles), but no longer P0-follow-up.

---

## Section 10 — Cross-path parity: does the fs-read pathology apply to the ORT lane?

**Date:** 2026-08-10 (later same day, follow-on to §9 skip-tar).
**Scope:** After landing the three P0 mitigations on wasi-nn-tvm-webgpu-hybrid,
does the same diagnosis carry to the wasi-nn-**ORT** path? This
section is the parity audit and result.

### 10.1 The ORT lanes at a glance

Cognition ships (or scaffolds) three ORT-flavored lanes today. They
differ in *which host provides `host:onnx-runtime`* and *whether the
composed artifact reaches WASI fs-read at all*:

| Lane | Composed artifact | ORT primitive satisfier | Adopt-mode bench? |
|---|---|---|---|
| Default ORT (M6/M7) | `inflect.runtime.wasm` | `web/src/runtime/onnx-runtime-impl.js` → `onnxruntime-web/wasm` (JS-native) with pre-warm cache | **No** — `adopt.test.mjs` exercises the load path but no `bench-*.sh` shell aggregator ships |
| Standalone ORT-wasm (M17/M18) | ORT-wasm producer component (`~/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm`), driven by `@tegmentum/onnxruntime-wasm-js`'s `InferenceSession` | Upstream ORT-wasm producer — cognition-side codec/router NOT on the path | `scripts/bench-ort-wasm-mobilenetv2-node.sh` (drives `web/test/bench-runtime-ort-wasm.mjs`) |
| wasi-nn-ORT provider stack (M17.7) | `inflect.composed.wasi-nn-ort-webgpu.wasm` and `inflect.adopt.wasi-nn-ort-webgpu.wasm` | wasi-nn-ORT satisfier (`crates/wasi-nn-ort-component/`) importing upstream ORT-wasm; wac-plugged together | **No adopt-mode Node+JSPI bench exists.** M17.8 native compose (`--provider=wasi-nn-ort-mobilenet-smoke`) targets `browser-webgpu-host` (native wasmtime, not Node+JSPI). |

The TVM analog to the *third* row — `bench-wasi-nn-tvm-webgpu.sh`
against `wasi-nn-smoke-hybrid.runtime.wasm` — is where the 37 s → 5.6 s
wall drop landed in §9. **No ORT sibling of that bench exists.** So
the direct question "does skip-tar apply to the ORT wasi-nn adopt
lane" cannot be answered by re-measurement today; it requires
authoring the bench harness first (≈2 h of compose-runtime.sh + driver
work, deferred).

### 10.2 Baseline measurement — the ORT-wasm bench (what IS runnable today)

```
scripts/bench-ort-wasm-mobilenetv2-node.sh, INFLECT_BENCH_RUNS=3, Node 26.5, arm64 Apple:

  run 1/3: inference_ms=36674.1 wall_ms=41228.5 argmax=470 samples=1000
  run 2/3: inference_ms=30975.0 wall_ms=35717.6 argmax=470 samples=1000
  run 3/3: inference_ms=29139.1 wall_ms=32647.4 argmax=470 samples=1000

  median: inference=30975.0 ms   wall=35717.6 ms   argmax=470/1000
```

Argmax stable at 470 — matches `mobilenetv2_reference.json`. Same
order of magnitude as the pre-mitigation TVM baseline (37 000 ms
wall), so a superficial reading would say "same pathology." **It is
not.**

### 10.3 Diagnosis — the ORT-wasm bench does not exercise fs-read

Evidence, in order of load-bearing:

1. **The bench never opens a WASI fd.** `web/test/bench-runtime-ort-wasm.mjs`
   reads model + input bytes via Node's `readFile()` (host-native, no
   WASI) then hands the raw `Uint8Array` straight to
   `InferenceSession.create(modelBytes, ...)`. No cognition-side
   `fs-open` / `fs-read` handler ever fires.
2. **The ORT-wasm loader's wasi-shim doesn't implement
   `descriptor.read`.** `~/git/onnxruntime-wasm/js/src/wasi-shim/providers.js`
   registers `descriptor.read-via-stream`, `descriptor.read`,
   `descriptor.read-directory`, `descriptor.readlink-at`, and
   `directory-entry-stream.read-directory-entry` as *trap-if-called*
   guards (comment: "If any fire, that's a signal ORT is trying to
   read files"). MobileNetV2 runs to completion under the bench →
   none of them fire → no fs-read chunking on the wire at all.
3. **The `session.load(bytes)` upload uses the fast path already.**
   `~/git/onnxruntime-wasm/js/src/wasm-loader.ts` uses
   `encodeFrameListU8(modelBytes)` at line 187 — the same TAG_LIST_U8_VIEW
   encoding as cognition's fs-read handler. `list<u8>` byte-boxing is
   not on this bench's critical path.
4. **The two per-inference hot slots
   (`mapped-range.read`, `queue-write-buffer`) already use both codec
   fast paths.** `~/git/onnxruntime-wasm/js/src/webgpu-shim/webgpu-router.js`
   case 18 emits via `encodeFrameListU8(bytes)`; case 6 handles the
   `Uint8Array` inbound form directly (`if (raw instanceof Uint8Array)
   data = raw`). No stale boxing on the WebGPU hot path.

**Conclusion:** the ORT-wasm bench's 30 s inference median has
nothing to do with the fs-read pathology this doc's earlier sections
diagnose on the TVM side. Skip-tar (which discards bytes the Layer-1
primitive was going to throw away) is inapplicable to ORT
categorically — ORT's `session::load` actually parses the bytes into
an ONNX graph. FS-READ-U8-VIEW is inapplicable to the specific
ORT-wasm bench above because the bench never touches fs-read at all.

### 10.4 What IS dominating the ORT-wasm bench's 30 s

Consistent with the earlier (2026-08-09) attribution in
`perf-mitigation-plan.md` §1.2 — the ORT-wasm bench's cost is
**per-crossing overhead on ~2,600 WebGPU crossings during
inference**, not `list<u8>` codec bloat. The relevant mitigation
lever is the PC-* series (`~/git/wasm-cm/docs/per-crossing-overhead-investigation.md`
PC-1 TRAMPOLINE-INLINE, PC-2 through PC-4) or the ORT-side "batch
ORT WebGPU EP compute-pass groups" work — both out of scope for
cognition-local changes.

### 10.5 Cognition-side codec audit

An audit of every cognition-owned JS `list<u8>` producer/consumer
site was run:

```
grep -nE "Array\.from\([^,]*u8\(" web/src/runtime/{codec,speech,onnx-runtime-impl,wasi-fs-impl,webgpu-host-impl}.js
```

**Zero hits.** All bytes-shaped payloads in cognition's adopt-lane
JS now flow through either `val.listU8(bytes)` (which the encoder
recognises and routes through TAG_LIST_U8_VIEW) or the codec's
Uint8Array-first slurp path. Specifically:

- `speech.js::fs-read` handler → `val.listU8(bytes)` (bd6845b).
- `speech.js::random-get-bytes` (both `wasip2:host/primitives` and
  `wasi:random/random`) → `val.listU8(bytes)`.
- `speech.js::mapped-range.read` (webgpu router case 17) →
  `bytesToU8List = (bytes) => val.listU8(bytes)`.
- `codec.js` encoder — `Uint8Array` payload in any `val.list(...)`
  auto-routes to TAG_LIST_U8_VIEW.
- `codec.js` decoder — legacy TAG_LIST + TAG_U8 producer output is
  fast-slurped into a `Uint8Array` view without per-element allocation.

No prophylactic FS-READ-U8-VIEW-style cleanup lands here — the work
is already done. `web/test/codec-list-u8-view.test.mjs` covers the
fast paths end-to-end (10 tests, all passing under Node 26.5).

### 10.6 Applicability of each TVM mitigation to the ORT lanes

| Mitigation | Default ORT (`inflect.runtime.wasm`) | ORT-wasm bench | wasi-nn-ORT (would-be adopt bench) |
|---|---|---|---|
| H1 runtime-guest ship | Applied (same binary in `web/public/runtime/`) | Applied via `@tegmentum/wasmos-browser` dep | Would apply once bench exists |
| FS-READ-U8-VIEW | Applied — used by any Inflect-over-ORT load that reads a `.onnx` off a preopen | N/A — bench doesn't touch fs-read | Would apply on `inference-provider-ort::load`'s `std::fs::read(model.onnx)` |
| Skip-tar | **Inapplicable** — ORT's `session::load` actually parses bytes; can't be discarded | Same | Same |
| Bulk fs-read (raise chunk cap) | Applicable but deferred (needs runtime-guest scratch cap raise) | N/A | Applicable but deferred |
| PC-* per-crossing floor | Applies but marginal on any of the above | **This is the actual lever** for the ORT-wasm bench's 30 s | Would apply once bench exists |

### 10.7 State of the ORT lane after this pass

**No cognition-local commits landed on the ORT side.** The audit
found the codec fast paths already in place. Skip-tar is
categorically inapplicable. The only remaining fs-read reduction
lever on the wasi-nn-ORT adopt lane is the deferred bulk-read
mitigation, which requires runtime-guest scratch cap changes upstream.

**Follow-up work** (not landed here, sized for a later pass):

1. Author `scripts/compose-runtime.sh --provider=wasi-nn-ort-webgpu-adopt`
   variant that runs `wasi-nn-ort-mobilenet-smoke` through the
   wasi-shim + wasmcm-transpile pipeline (analog of the M18.9-A native
   compose but for the adopt lane).
2. Author `web/test/bench-runtime-wasi-nn-ort-webgpu.mjs` + shell
   aggregator on the model of `bench-wasi-nn-tvm-webgpu.sh`.
3. Measure baseline. Because `wasi-nn-ort-mobilenet-smoke::run` reads
   the ~14 MB MobileNetV2 model with `std::fs::read` and passes the
   bytes verbatim through `graph::load` → `session::load`, the fs-read
   is on the critical path (unlike the TVM lane where `session::load`
   discarded them). FS-READ-U8-VIEW alone should trim wall-clock;
   skip-tar cannot apply.
4. If the bench's inference median lands within an order of magnitude
   of the M18 wasmtime standalone (~253 ms for MobileNetV2), the
   attribution can be closed. Otherwise return here with the same
   layered-attribution methodology §7-9 used on TVM.

### 10.7.1 Follow-up pass 2026-08-10 — blockers surfaced, bench NOT built

**Date:** 2026-08-10 (later same day).
**Scope:** dedicated attempt to author the wasi-nn-ORT adopt-mode
Node+JSPI bench listed in §10.7 items 1-4. Reports the specific
foundational gaps a subsequent agent must close first.

**Bench NOT built.** Two upstream-of-cognition-bench blockers were
found; both are foundational (not scaffolding), and going around them
would either violate the "no touching `web/src/runtime/speech.js`" scope
constraint or fabricate a bench harness that cannot actually
instantiate the composed artifact.

**Blocker 1 — `wasi-nn-ort-mobilenet-smoke` lacks a `tester`
custom-frame ABI export.** The crate's `wit/world.wit` exports only
`wasi:cli/run@0.2.3` — designed for `browser-webgpu-host` native
wasmtime invocation (M17.8). The TVM sibling
`crates/wasi-nn-vits-smoke/wit/world.wit` exports BOTH
`tegmentum:wasi-nn-vits-smoke/tester` (called via
`boot.driver.callExport(instanceHandle, 'tegmentum:.../tester#run',
argFrame)` from the Node+JSPI harness) AND `wasi:cli/run@0.2.3`
(for the native path). The ORT sibling needs the same dual export
before the Node harness has anything to call.

Sizing: mirror `wasi-nn-vits-smoke`'s `tester` interface shape
(record with `sample-count`, `argmax`, `argmax-value`, plus optional
diagnostic `note`), add a `Guest for tester` impl in `src/lib.rs`
that shares the existing `smoke_impl` core with the `wasi:cli/run`
path. ~30 min including cargo-component regeneration of `bindings.rs`.

**Blocker 2 — `wasi:cli/terminal-*@0.2.6` version mismatch on the
ORT provider stack.** The upstream ORT-wasm producer component at
`~/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm`
imports `wasi:cli/terminal-*@0.2.6` (verified via
`wasm-tools component wit`). After `wac plug` composes it onto the
`wasi-nn-ort-component` satisfier (which imports @0.2.3 wasi surfaces),
the resulting `inflect.composed.wasi-nn-ort-webgpu.wasm` retains the
@0.2.6 terminal imports. Downstream `wac plug` with `wasi_stack.wasm`
(exports @0.2.3 wasi surfaces, none of which cover terminal-*)
satisfies the environment/exit/io/std*/clocks/filesystem @0.2.6
imports via semver-compat but leaves terminal-*@0.2.6 open. The
current `inflect.adopt.wasi-nn-ort-webgpu.wasm` on disk still lists
five `wasi:cli/terminal-*@0.2.6` imports at the outer boundary.

The Node+JSPI harness's `web/src/runtime/speech.js::buildImportSpec()`
hardcodes `wasi:cli/terminal-*@0.2.3` null-routers (lines
1193-1197). `wasmcm_instantiate_with_imports_v2` (in
`wasmcm_runtime_guest.wasm`) matches interface-name+version
exactly and will fail with `component-level import
'wasi:cli/terminal-input@0.2.6' was not satisfied by the caller`
(the same error class the speech.js line 1207-1211 comment
documents for `browser:webgpu/types@0.9.0`).

Verification the semver-satisfy path DOES work when a shim exists:
plugging `wasi_stack.wasm` (@0.2.3 exports) into the ORT provider
stack resolves the `wasi:cli/stdin@0.2.6` import cleanly. The
terminal-* imports remain solely because `wasi_stack.wasm` doesn't
export terminal-* at any version.

Sizing options for a follow-up agent:
1. Author a `crates/terminal-null-shim` crate (~60 lines Rust +
   ~15 lines WIT) that uses cognition's vendored `wasi:cli@0.2.3`
   terminal interfaces and exports null impls (`get-terminal-stdin`
   etc. return `option::none`). Build as a wasm component and wac
   plug it into the compose pipeline after `wasi_stack.wasm`. Relies
   on `wac plug`'s semver-satisfy to bridge @0.2.3 exports onto
   @0.2.6 imports (proven above). ~1 h including build script,
   compose integration, and validation.
2. Rebuild the upstream ORT-wasm producer against `wasi:cli@0.2.3`
   WIT so the whole chain stays at @0.2.3. Out of cognition scope.
3. Modify `web/src/runtime/speech.js` to register terminal-*@0.2.6
   null-routers in addition to the @0.2.3 ones. **Explicitly
   forbidden by the follow-up task scope this agent was run under
   ("Do NOT touch web/src/runtime/speech.js").**

**Recommended sequence for a follow-up agent:**

1. Land Blocker-1's `tester` interface extension on
   `wasi-nn-ort-mobilenet-smoke` (contained, independently useful,
   no new dependencies).
2. Land Blocker-2's `terminal-null-shim` crate (small, no
   dependencies on ORT bench work).
3. Extend `scripts/compose-runtime.sh` or author a new
   `scripts/compose-wasi-nn-ort-smoke.sh` mirroring the TVM
   `compose-wasi-nn-smoke.sh` recipe, with an added `wac plug
   … terminal-null-shim` step after the `wasi_stack.wasm` plug.
4. Author the `web/test/bench-runtime-wasi-nn-ort-webgpu.mjs` driver
   as a near-copy of `bench-runtime-wasi-nn-tvm-webgpu.mjs`, swapping
   `MODEL_DIR` for `~/git/onnxruntime-wasm/tests/fixtures/`, the
   composed name for the ORT variant, and the tester interface name
   to `tegmentum:wasi-nn-ort-mobilenet-smoke/tester#run`.
5. Author `scripts/bench-wasi-nn-ort-webgpu.sh` as a near-copy of
   `bench-wasi-nn-tvm-webgpu.sh` with the srcsha guard pointed at
   `crates/wasi-nn-ort-mobilenet-smoke/scripts/compute-src-sha.sh`
   (which also needs authoring — 30-line copy of the TVM sibling).

**Evidence trail for this pass:**
```
$ wasm-tools component wit ~/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm | grep terminal
    import wasi:cli/terminal-input@0.2.6;
    import wasi:cli/terminal-output@0.2.6;
    import wasi:cli/terminal-stdin@0.2.6;
    import wasi:cli/terminal-stdout@0.2.6;
    import wasi:cli/terminal-stderr@0.2.6;

$ wasm-tools component wit target/wasm32-wasip1/release/inflect.adopt.wasi-nn-ort-webgpu.wasm | grep -E "^  import"
    import browser:webgpu/types@0.9.0;
    import browser:webgpu/gpu@0.9.0;
    import wasi:cli/terminal-input@0.2.6;
    import wasi:cli/terminal-output@0.2.6;
    import wasi:cli/terminal-stdin@0.2.6;
    import wasi:cli/terminal-stdout@0.2.6;
    import wasi:cli/terminal-stderr@0.2.6;
    import wasip2:host/primitives@0.1.0;

$ wasm-tools component wit target/wasm32-wasip1/release/wasi_stack.wasm | grep -E "^  export"
    export wasi:io/error@0.2.3;
    export wasi:io/streams@0.2.3;
    export wasi:io/poll@0.2.3;
    export wasi:cli/environment@0.2.3;
    export wasi:cli/exit@0.2.3;
    export wasi:cli/stdin@0.2.3;
    export wasi:cli/stdout@0.2.3;
    export wasi:cli/stderr@0.2.3;
    export wasi:clocks/wall-clock@0.2.3;
    export wasi:clocks/monotonic-clock@0.2.3;
    export wasi:random/random@0.2.3;
    export wasi:filesystem/types@0.2.3;
    export wasi:filesystem/preopens@0.2.3;
    # NOTE: no wasi:cli/terminal-* exports at ANY version.
```

Mobilenet fixtures ARE present at
`~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.{ort,onnx}`,
`mobilenetv2_sample.bin`, and `mobilenetv2_reference.json`
(argmax=470). Model + input paths carry through directly; no
fixture-generation work is needed.

**No baseline recorded.** §10.7 status remains: no adopt-mode
Node+JSPI wasi-nn-ORT bench exists; PC-* mitigation attribution on
the wasi-nn-ORT path is still un-measurable. When the two blockers
above land, §10.6's "wasi-nn-ORT (would-be adopt bench)" column
becomes populated with actual numbers.

### 10.7.2 Follow-up pass 2026-08-10 (continued) — bench UNBLOCKED, baseline recorded

**Date:** 2026-08-10 (later same day; picks up from §10.7.1 above).
**Status (as of 2026-08-11):** the 62-104 s baseline recorded here is
historical / pre-mitigation. §10.7.3 below decomposes it, and
[`ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md)
§11.1 (cross-referenced from
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) §11.1)
reconciles the 62-vs-104 s alternation as cold-vs-warm (not a
regression). Post-mitigation baseline is now **cold ~2.6 s / steady
~2.1 s** — see the top-of-doc "Current baselines" table in
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) and the
FS-READ-CHUNK-SIZE + GRAPH-LOAD-BYTES-VIEW-SEAM shipped rows in the
mitigation status ledger.
**Scope:** close the two §10.7.1 blockers + a third that surfaced
after they landed, then measure the wasi-nn-ORT adopt-mode
Node+JSPI baseline that §10.7 items 1-4 called for.

**Blockers 1 + 2 landed** (before this pass, since §10.7.1):

- Blocker 1 — `wasi-nn-ort-mobilenet-smoke::tester#run` custom-frame
  ABI export shipped in commit `95ac3e5` (`feat(wasi-nn-ort-mobilenet-smoke):
  add tester custom-frame ABI export`).
- Blocker 2 — `crates/terminal-null-shim` shipped in commit `d85c275`
  and plugged into the compose pipeline in `365523b`. The composed
  `wasi-nn-ort-smoke.runtime.wasm` no longer lists `wasi:cli/terminal-*`
  at any version at the outer boundary (verified via
  `wasm-tools component wit`).
- The `wasi-nn-ort-webgpu` bench harness (this repo's
  `scripts/bench-wasi-nn-ort-webgpu.sh` + `web/test/bench-runtime-wasi-nn-ort-webgpu.mjs`)
  shipped in commit `b48786e`.

**Blocker 3 (surfaced during this pass) — `browser:webgpu/gpu@0.9.0`
wire-order mismatch between ORT and TVM composed guests.** With
Blockers 1 + 2 closed, running the ORT bench trapped at
`wasmcm_instantiate_with_imports_v2`:

```
canon-lower target func_idx=23 exceeds the HostCallback's declared num_funcs=23
```

Root cause: `web/src/runtime/speech.js`'s `WEBGPU_NUM_FUNCS = 23` +
router NAMES table were hard-coded for the TVM-batched composed
guest (23 slots). The upstream ORT-wasm producer keeps two extra
methods live that the TVM-batched guest strips via LTO:

- `[method]device.on-submitted-work-done` — TVM never awaits queue
  completion synchronously; ORT does.
- `[method]device.create-compute-pipeline` (single-item) — the
  ORT-wasm producer uses it directly; TVM moved to the batched
  `create-compute-pipelines-async` in PIPELINE-BATCH.

Wire count on the ORT composed guest is therefore 24 slots (24th
= `request-adapter`), and wire ordering shifts because
`on-submitted-work-done` slots in between `submit` and
`create-buffer`. Read directly from the composed artefact type via
`wasm-tools print web/public/runtime/wasi-nn-ort-smoke.runtime.wasm`
(the `type $ty-browser:webgpu/gpu@0.9.0` block).

**Fix.** Refactored `makeWebGpuRuntimeRouter` in
`web/src/runtime/speech.js` to accept an `opts.names` wire-order table
and dispatch on canonical method NAME (not wire slot) so both the
TVM-batched and ORT wire orderings hit the same switch body. Added
handlers for the two ORT-only methods (canonical case 23 =
`on-submitted-work-done`, canonical case 24 = single-item
`create-compute-pipeline`). Extended `configureRuntimePipeline` with a
`webgpuVariant: 'tvm-batched' | 'ort'` selector; default stays
`'tvm-batched'` so every existing TVM caller is a no-op. The ORT
bench driver passes `webgpuVariant: 'ort'`.

**Correctness gate.** `wasi-nn-ort-mobilenet-smoke` asserts argmax
= 470 on every run; the ORT-wasm reference fixture
(`~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2_reference.json`)
pins this against the deterministic-ramp input. All 3 baseline runs
reported argmax=470 and argmax_value=15205.5009765625; bench driver
throws on mismatch.

**Baseline measurement.** Apple arm64 / Node 26.5, N=3 via
`scripts/bench-wasi-nn-ort-webgpu.sh`, live external load (not
truly idle — same box class as the PIPELINE-BATCH re-measurement
pass above, but no explicit load-avg cap). All values in
milliseconds.

| Provider              | inference_med | inference_min | wall_med | wall_min | argmax |
| --------------------- | ------------: | ------------: | -------: | -------: | -----: |
| wasi-nn-ort-webgpu    |        103673 |         92531 |   103968 |    92717 |    470 |

Per-run detail: inference 127713 / 103673 / 92531 ms;
wall 128133 / 103968 / 92717 ms; argmax 470 / 470 / 470;
argmax_value 15205.500... on every run.

**Interpretation.**

- **The ORT lane on WebGPU is ~104 s per MobileNetV2 pass.** This
  is ~410× slower than the M18 native wasmtime standalone
  (~253 ms for MobileNetV2), and ~3.5× slower than the ORT-wasm
  standalone Node bench (30 s inference median reported in the
  perf-doc §0). Comparable to the TVM-webgpu-hybrid decoder pass
  (~4.6-4.9 s wall_med at N=58) only in shape — the ORT path is
  ~21× that number. The layered attribution from §7-9 for TVM will
  need to be redone for ORT.
- **PC-1 leverage is invisible at this magnitude.** PC-1's predicted
  ~2 ms/inference win (~800 ns × 2500 crossings) is <0.002% of the
  observed wall. This confirms §10.6's row 4 ("PC-* per-crossing
  floor: Applies but marginal") for the wasi-nn-ORT lane too — the
  cost is somewhere other than the per-crossing shim. The trap-
  attribution pass this bench was authored to enable (per-stage
  wall timers around `graph::load` / `init_execution_context` /
  `compute`, plus a WebGPU-crossing counter) is now the next lever.
- **The ~104 s wall does NOT include model-file I/O.** The bench's
  `inference_ms` window is around `boot.driver.callExport(...)` on
  `tegmentum:wasi-nn-ort-mobilenet-smoke/tester#run`; the guest's
  `std::fs::read` of the 14 MB `.ort` model happens INSIDE that
  window, but the JS-side codec now takes the TAG_LIST_U8_VIEW
  fast path (~30 ms end-to-end per the perf-doc measurements),
  so fs-read is at most single-digit percent of the wall. The
  remainder is unattributed and is the next investigation gate.

**Bench UNBLOCKED.** §10.7's four follow-up items are all now
closed; the wasi-nn-ORT adopt-mode Node+JSPI bench exists,
executes end-to-end, and reports a stable baseline. §10.6's
"wasi-nn-ORT (would-be adopt bench)" column can be renamed to
"wasi-nn-ORT adopt bench" and populated with the numbers above.
The next open question is layered attribution on the ORT lane —
where the 104 s actually lives — analogous to §7-9's TVM pass.

**Cross-repo commits.** None required. All fixes were local to
`cognition/web/src/runtime/speech.js` +
`cognition/web/test/bench-runtime-wasi-nn-ort-webgpu.mjs`. wasm-cm
runtime-guest binary + wasmcm-transpile + wit-js-bindgen are
byte-unchanged.

### 10.7.3 Follow-up pass 2026-08-10 (continued) — layered attribution of the wasi-nn-ORT bench

**Date:** 2026-08-10 (late evening; picks up from §10.7.2 above).
**Scope:** layered per-phase attribution of the 62-104 s wasi-nn-ORT
adopt-mode inference wall §10.7.2 recorded. Direct analog of §7-9's
TVM pass. Full write-up at
[`docs/ort-104s-bench-investigation.md`](ort-104s-bench-investigation.md);
this section is the linkage + summary.

**Method.** Instrumented `crates/wasi-nn-ort-mobilenet-smoke/src/lib.rs`
+ `crates/wasi-nn-ort-component/src/lib.rs` with a batched-flush
profile mod (14 + 10 marks, `SystemTime`-based absolute wall
timestamps so cross-crate marks interleave correctly) + a per-
canonical-index WebGPU crossing counter wrapping
`makeWebGpuRuntimeRouter` in `web/src/runtime/speech.js`. N=3, argmax=470
held on every run. Instrumentation reverted before commit.

**Result — phase attribution (median run, inference_ms=62426):**

| Phase | Wall (ms) | % |
|---|---:|---:|
| smoke: `fs::read(model.ort)` (14 MB) | 9874 | 15.8 |
| smoke: `fs::read(input.bin)` (588 KB) | 365 | 0.6 |
| graph::load: 14 MB `list<u8>` cross-component crossing (smoke → satisfier) | 6836 | 10.9 |
| nn-ort-comp: `ort::Session::load` (ONNX parse + WGSL compile + EP setup) | 6304 | 10.1 |
| init_execution_context + Tensor::new + compute cross | 240 | 0.4 |
| **`session.run` (ORT inference)** | **37561** | **60.2** |
| return path | 4 | ~0 |
| **Total identified** | 62184 | 100 |

Phases sum to within 1% of measured `inference_ms` on all three runs.

**Result — WebGPU crossings:** 3108 per inference. Top by count: 522
create-buffer + 522 buffer.destroy (5 alloc/free per op), 319 queue-
write-buffer, **101 on-submitted-work-done (sync GPU fence after
EVERY submit)**, 101 map-async / mapped-range.read / buffer.unmap
(readback per op), 57 create-shader-module + 57 create-compute-pipeline
(single-item, not batched — the ORT-wasm producer imports the single-
item slot instead of TVM's batched shape). **JS-side WebGPU handler
wall totals only ~430 ms** (sync + async) across those 3108 crossings
— **~99% of `session.run` is guest-side** (ORT-wasm C++ under V8
wasm + 101 JSPI stack unwinds for the sync fences).

**Interpretation.**

- **`session.run` (60% of wall) is the dominant phase.** ~99% of it
  is guest-side, not JS-side. The 101 on-submitted-work-done crossings
  imply the ORT WebGPU EP synchronously awaits queue completion after
  every submit — 101 JSPI stack unwinds per MobileNetV2 inference.
- **`graph::load` (37% of wall) splits four ways:** fs::read (16%),
  wit-bindgen list<u8> cross (11%), ORT session load (10%), tail
  (<1%). ~44% of graph::load is ORT-wasm C++; ~56% is cognition-
  attackable (fs::read + wit-bindgen cross).
- **§10.7's prior prediction that "the ORT lane is per-crossing
  dominated" is refuted.** Per-crossing floor × 3108 crossings ≈
  30 ms — <5% of wall. The ORT lane is **guest-CPU dominated**.
- **Comparison to reference lanes:** cognition adopt `session.run`
  = 37.5 s vs upstream Node+JSPI direct 29.7 s (~26% gap, run-noise-
  bound); cognition `inference_ms` = 62 s vs upstream direct `wall_ms`
  = 33 s (25 s cognition overhead in the fs::read + list<u8> cross +
  Session::load + adapter tail — all attackable).

**Top mitigations (see full catalog in the sibling doc):**

1. **ORT-EP-SUBMIT-BATCH** (P0, ~1-3 d upstream at
   `~/git/onnxruntime-wasm`) — batch ORT's per-op submit + fence
   loop; 101 fences → ~5-15. Save 5-15 s of session.run. Benefits
   both cognition and direct-wasmos-browser lanes.
2. **FS-READ-CHUNK-SIZE** (P1, ~1-2 d) — bump wasi_stack's read
   chunk size (4-8 KB → 1 MB); 14 MB fs::read from 200-3500 crossings
   to ~14. Save 3-8 s. Fix in vendored
   `~/git/wasi-rs/wasi-p2-filesystem-cm/`.
3. **GRAPH-LOAD-BYTES-VIEW-SEAM** (P1, ~2-4 d) — extend
   TAG_LIST_U8_VIEW-shape fast path to guest→guest cross-component
   crossings. Save 4-6 s. Fix in wasm-cm.

**Bench attribution UNBLOCKED.** §10.6's "wasi-nn-ORT adopt bench"
row now has per-phase attribution + a top-mitigation direction.
§10.7's four follow-up items were closed in §10.7.1-2; this pass
closes the "layered attribution on the ORT lane" open question §10.7.2
left as the next gate.

**Cross-repo commits.** None. All instrumentation was local and
reverted before the doc commit. wasm-cm runtime-guest binary +
wasmcm-transpile + wit-js-bindgen byte-unchanged.
