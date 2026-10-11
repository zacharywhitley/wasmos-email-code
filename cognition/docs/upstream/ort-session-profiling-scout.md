# Scout: ORT session profiling for definitive XNNPACK delegation proof

## Status

Design sketch — not implemented. Task #489 in the follow-up queue.

## Why

`ort-wasi-nn-xnnpack` row is live and gives argmax=470 with a 2.1×
warm speedup over `ort-wasi-nn-webgpu`. Delegation is currently
confirmed via a trap-pattern proxy (task #483): with `ORT_EP=""` the
session load traps in `SessionState::SessionState`, but with
`ORT_EP=xnnpack` it succeeds — arguing the XNNPACK EP is registered
and populating allocators in a way empty/CPU-fallback wouldn't. But
this doesn't prove which specific graph nodes are actually
delegated. A silent CPU-fallback for some subset of nodes would look
identical.

ORT ships a first-class per-op profiler; wiring it in gives us:
1. Definitive proof of delegation (`cat` field on each event names
   the EP that handled the node).
2. A follow-on artifact for tuning (dispatch times per kernel).

## The API surface

Two entry points in `include/onnxruntime/core/session/onnxruntime_c_api.h`:

```
OrtApi::EnableProfiling(OrtSessionOptions* options,
                        const ORTCHAR_T* profile_file_prefix);
// Called BEFORE session creation. ORT writes JSON to
// <prefix><timestamp>.json when the session runs.

OrtApi::SessionEndProfiling(OrtSession* session,
                            OrtAllocator* allocator,
                            char** out);
// Called AFTER at least one Run. Returns the actual filename
// (allocated via allocator, must be freed by caller).
```

Output format: Chrome Trace Event JSON — one array of event objects.
Each op emits one event with:
- `name`: op name (e.g. `Conv_1`)
- `cat`: kernel category, includes EP name — `Node:Conv:XNNPACK` for
  XNNPACK-delegated ops, `Node:Conv:CPUExecutionProvider` for CPU
  fallback
- `dur`: duration in microseconds
- `ph`: `"X"` (complete event)

To count XNNPACK delegation: `jq '[.[] | select(.cat | contains("XNNPACK"))] | length'`.

## Implementation sketch

Two blockers today:

### Blocker 1 — guest filesystem is read-only

The composed adopt mounts `/models` (fixture dir) as read-only via
the JS harness's `fsProvider`. ORT would need to write the profile
JSON somewhere it can. Options:

- **Extend `fsProvider` to mount a writable `/profile` dir**.
  Cognition-side change; low risk. JS harness reads the file after
  `SessionEndProfiling` returns the filename.
- **Route profile bytes through the host:onnx-runtime WIT surface**.
  Add `session.enable-profiling() -> ()` and
  `session.end-profiling() -> result<list<u8>, runtime-error>` to
  the WIT. Guest impl calls `EnableProfiling` with a
  `/dev/null`-shaped file prefix, then `SessionEndProfiling` reads
  the resulting file into memory via wasi:filesystem and returns
  the bytes. Cleaner separation but more WIT surface.

### Blocker 2 — envvar plumbing

The ORT-wasm's host_onnx_runtime_impl.cc reads env at session load
(`ORT_EP`, `ORT_LOG_LEVEL`). Add `ORT_PROFILE_PREFIX` to enable
profiling opt-in from the bench script. Otherwise every session
load pays the profiling overhead (small — a few % — but not free).

## Rough scope

- Extend `host_onnx_runtime_impl.cc`: read `ORT_PROFILE_PREFIX`, call
  `EnableProfiling(options, prefix)` at session load. (~10 lines)
- Add WIT method `session.end-profiling() -> result<list<u8>,
  runtime-error>` OR extend `fsProvider` in bench harness. (~50-100
  lines depending on route)
- Bench-side: after Run, either read the WIT return or read the
  `/profile/*.json` file. Assert the count of `XNNPACK`-cat events
  matches an expected floor (MobileNetV2 has ~66 Conv nodes; if
  XNNPACK delegates the conv ops, we expect ~40+ XNNPACK events).
  (~30 lines)
- Recompose cycles: 3-4 (add API, wire bench, verify).

## Estimate

3-4 hours of focused work. Value: converts medium-confidence
delegation claim into definitive per-op count, giving both a
regression gate (row surface) and a tuning artifact (per-op timing).

## Not doing right now because

- Row is already live and argmax=470 with 2× warm speedup — the
  ablation story is intact.
- Two ORT tree variants + two composed adopts already cover the
  aggregator matrix. Profile data isn't the missing piece.
- If XNNPACK delegation regresses (someone breaks patches/0010,
  or ORT bumps forward), the perf regression would surface in
  warm-median numbers before this profile pipeline would catch it.

## Update — writable-mount observability partially plumbed

Landed 2026-08-26 (cognition commit TBD, ORT-wasm commit TBD):

- `wasi-fs-impl.js::createNodeFsProviderFromModule` now accepts a
  per-mount `readWrite: true` opt-in; fsOpen honors write+create+
  truncate flags, fsWrite (sequential) and fsPwrite (positional) both
  buffer into memory + flush on fsClose via `writeFileSync`.
- `speech.js` primitives router now delegates `fs-write` and
  `fs-pwrite` to the provider (with a `typeof … === 'function'`
  gate so read-only providers keep the pre-existing permission-
  denied behaviour).
- `host_onnx_runtime_impl.cc::session::load` writes a JSON status
  blob to `/scratch/ort-status.txt` using raw `open()` +
  `write()` + `close()`.
- Bench harness mounts `/scratch → mkdtemp()` as readWrite and
  parses the status file into `ep_name=… ep_registered=…` fields on
  the RUN: line + BENCH: line. `INFLECT_KEEP_SCRATCH=1` preserves
  the dir for post-mortem inspection.

### Resolved 2026-08-26 — end-to-end status surface live

Two rebuilds unblocked the end-to-end path:

1. **Rebuild wasi-rs at c10b4ac** (pre-@0.2.6 WIT bump). Fresh
   `wasi_p2_io.component.wasm` + `wasi_p2_filesystem.component.wasm`
   with c10b4ac's `descriptor.write` → `fs-pwrite` routing. Peer's
   wasi-rs HEAD bumped WIT tags to @0.2.6 in f3433b8, which
   cognition's wasi-stack.wac at @0.2.3 refuses to compose against —
   c10b4ac is the last pre-bump commit that has the write routing
   fix.
2. **Flush eagerly in `wasi-fs-impl.js::fsWrite` / `fsPwrite`.**
   wasi-libc under wasi-p2 opens + writes but never routes the
   guest's `close(fd)` through our fs-close host primitive
   (descriptor-drop stays inside the wasi-rs shim). Batched flush-on-
   close lost the bytes. Write-through gives the observable-on-disk
   semantic callers expect; small telemetry writes don't need
   throughput.

End-to-end verified:

```
BENCH: provider=wasi-nn-ort-xnnpack model=mobilenetv2 argmax=470
       warm_samples=3 warm_low_confidence=false
       ep_name=xnnpack ep_registered=true
```

`ep_name=xnnpack ep_registered=true` on the BENCH: line. Also
verified `ORT_EP=""` produces `ep_registered=false error=…` and
`ORT_EP=browser-webgpu` produces `ep_registered=true` on the
WebGPU variant. Cognition commit 0eed38e.

Rebuild recipe if peer's wasi-rs HEAD drifts forward again:

```bash
cd ~/git/wasi-rs && git worktree add ~/git/wasi-rs-c10b4ac c10b4ac
cd ~/git/wasi-rs-c10b4ac && just build-cores && just build-components
cd ~/git/wasi-rs-c10b4ac/dist && for base in cli clocks filesystem io random; do
  cp wasi_p2_${base}_cm.component.wasm ~/git/wasi-rs/dist/wasi_p2_${base}.component.wasm
done
```

### Update 2026-08-26 — full profiling attempted, deferred at ORT logging OOB

**What landed (kept — stable + observable):**

- `session_helpers.h::CreateEnvAndOptions` reads `ORT_PROFILE_PREFIX`
  env at session create and, when non-empty, calls
  `ort->EnableProfiling(options, prefix)` before `CreateSession`.
- `MaybeEndProfiling(SessionResources*)` — idempotent
  SessionEndProfiling flush, fires once. Called from
  `method_session_run` tail (so the JSON file lands before the bench
  harness reads /scratch/) AND from `ReleaseSession` (fallback for
  the no-Run path).
- Guest status blob at `/scratch/ort-status.txt` extended with
  `"profile_prefix":"…"` field when profiling is on — so the bench
  harness can tell whether the guest received the env.
- Bench harness at `bench-runtime-wasi-nn-ort-webgpu.mjs` gains a
  `PROFILE:` line: reads `${SCRATCH_DIR}/ort-profile-*.json`, parses
  Chrome Trace Events, prints `PROFILE: file=… node_events=N EP=…`
  with per-EP delegation breakdown. Falls back to `note=no-profile-
  json-in-scratch` when the file's absent.

**What was reverted (patch 0011 attempted, backed out):**

Attempted to narrow ORT's `profiler.h::profile_stream_` guard from
`#if defined(__wasm__)` (uses `std::cout`) to `#if defined(__wasm__)
&& !defined(__wasi__)` — under wasi-sdk, the `std::ofstream` branch
would open the profile file on the writable `/scratch` mount.

Rebuild landed cleanly, but every subsequent bench trapped mid-
Initialize in a destruction chain:

```
InferenceSession::Initialize()
  → SessionState::~SessionState()
  → ExLibLoader::~ExLibLoader()
  → Capture::~Capture()          (logging)
  → LoggingManager::Log()
  → OStreamSink::SendImpl()      (writes to std::cerr)
  → basic_ostream::sentry::sentry()  ← wasm memory access OOB
```

The trap fires ONLY when profiling is enabled; without
`ORT_PROFILE_PREFIX` set the same binary runs cleanly (argmax=470,
`ep_registered=true`, warm=140ms). Bench survives with profile
disabled, so patch 0011 was reverted to keep the aggregator flow
stable. The `basic_ostream::sentry` OOB is in ORT's logging path
writing to `std::cerr` — likely wasi-libc-p2's cerr streambuf isn't
fully initialized when logging fires from a destruction chain
started inside `InferenceSession::Initialize()`. Investigation
notes:

- `OStreamSink` is constructed with `std::cerr` in
  `sinks/cerr_sink.h`.
- Initialize failure destroys `SessionState`, which destroys
  `ExLibLoader`, whose `Capture` destructor emits a log line via
  `LoggingManager::Log`.
- Under wasi-sdk that write goes to `wasi:cli/stderr` which was
  supposed to be idempotent.

To resurrect patch 0011 (next session):
- Bisect at exactly which InferenceSession::Initialize step
  fails when profiling is on (StartProfiling itself, or something
  downstream that reads profile_stream_).
- Either fix the actual failure so Initialize succeeds under
  profiling on wasi-sdk, OR redirect ORT's logging to a nop sink
  when there's no real logger wired.

**Current observability posture (stable):**

- `EP:` line surfaces the registered EP (task #6 gate).
- `PROFILE:` line surfaces "no-profile-json-in-scratch" today —
  documented as "profiling infra wired, per-op-count blocked on
  the OOB above". Confidence in XNNPACK delegation still rests on
  the trap-pattern proof (task #483) + 2× warm speedup + this
  session's ep_registered=true.

## Update 2026-08-26 — OStreamSink OOB fixed, EfficientNet-Lite4 unblocked

Landed as ORT-wasm patch `0011-null-log-sink-under-wasm.patch` (commit
`9d5849e`). Redirects `MakePlatformDefaultLogSink()` to a `NullLogSink`
under `__wasm__` instead of `CLogSink`. Every path that reached
`OStreamSink::SendImpl → basic_ostream::sentry` now hits a no-op sink
and returns cleanly.

### What's unblocked

- **EfficientNet-Lite4 bench row (XNNPACK).** ~183-node graph emits
  enough log lines during `SessionState::FinalizeSessionState` to
  reach the unwind; MobileNetV2's ~66 nodes doesn't. Confirmed:
  argmax=916 matches
  `~/git/onnxruntime-wasm/tests/fixtures/efficientnet_lite4_reference.json`,
  argmax_value=0.02781982... to 4 decimals. Wrapper at
  `scripts/bench-wasi-nn-ort-efficientnet.sh`.
- **`ORT_PROFILE_PREFIX` — full loop closed.** Patch 0012
  routes ORT's `profile_stream_` through `std::ostringstream` under
  `__wasi__` and flushes the accumulated JSON in one shot at
  `EndProfiling` via POSIX `::open` + `::write` + `::close` (mirror
  of the ort-status.txt path in
  `src/driver/host_onnx_runtime_impl.cc`). Avoids libc++'s
  buffered `std::ofstream` path entirely — the previous
  `#if defined(__wasm__) && !defined(__wasi__)` narrowing landed
  fs-open of the profile file but the subsequent buffered writes
  never routed through the wasi-p2-filesystem-cm primitives,
  tripping `RangeError: offset is out of bounds` at
  wit-js-bindgen's `writeErrDisc`.

  Bench harness reads the file after Run and emits per-EP
  node-event counts on a `PROFILE:` line — surfaced by
  `scripts/bench-wasi-nn-ort-webgpu.sh` alongside the existing
  BENCH: aggregator row (cognition commit 39b5bdb).

### Follow-up — EfficientNet-Lite4 under browser-webgpu (FIXED)

compute() succeeds cleanly (no trap, no error), but the output
tensor is all zeros. Dump added to the smoke consumer (gated on
`ORT_SMOKE_DUMP_LOGITS=1`) confirms:

```
outputs=[Softmax:0:dims=[1,1000]:ty=Fp16]
LOGITS_DUMP total=1000 nz=0 nan=0 min=0.0 max=0.0
    head=[0,0,0] at916=0 tail=[0,0]
```

Every element of the post-Softmax output is exactly 0.0 (no NaN,
no Inf — just zeros). Since a mathematically well-formed Softmax
never returns all-zeros (it's a probability distribution summing
to 1), the tensor was either (a) never written by the Softmax
kernel (default-initialized buffer, which starts zero-filled) or
(b) fed all-`-Inf` input where WebGPU's Softmax kernel deviates
from the CPU EP reference.

Contrast — the same code path on MobileNetV2:

```
outputs=[mobilenetv20_output_flatten0_reshape0:dims=[1,1000]:ty=Fp16]
LOGITS_DUMP total=1000 nz=1000 nan=0
    min=-10152 max=15205
    head=[239,1489,3033] tail=[377,995]
```

1000 non-zero values, sane magnitudes, argmax=470 matches
reference. So the WebGPU EP is functional; something is
model-specific about EfficientNet-Lite4.

Both models return `ty=Fp16` metadata but 4000 bytes for 1000
elements — the tensor is actually fp32 in memory, the type label
is a producer-side artifact and not the failure signature.

Setting `ORT_WEBGPU_PREFERRED_LAYOUT=NCHW` (via the
`AddSessionConfigEntry("ep.webgpuexecutionprovider.preferredLayout")`
knob added to `src/driver/session_helpers.h::CreateEnvAndOptions`)
did NOT change the output — same all-zeros result, same 179 ops
still on browser-webgpu. So the failure isn't about which layout
the transformer picks.

Profile op mix (unchanged from the earlier snapshot):

```
BrowserWebGpuExecutionProvider Conv 91, Clip 61, Add 23,
    Transpose 1, Squeeze 1, Gemm 1, Softmax 1
CPUExecutionProvider           AveragePool 1
```

Bisection sketch for the next pass:

1. Force each individual op to CPU EP (one at a time) via the
   `ep.executionprovider.excluded_ops` config key or a targeted
   attribute — find which op flip toggles argmax=0 → argmax=916.
2. Prime suspect list: Transpose (perm=[0,3,1,2] tiled path
   channels_first branch — the transpose kernel's math checks out
   on paper but the tiled shader access pattern under WebGPU
   deserves a direct byte-for-byte comparison against the CPU
   reference on a minimal Transpose-only model).
3. Runner-up: Clip(0,6) on WebGPU — MobileNetV2 uses Relu, so
   this codepath is only exercised by EfficientNet. Bug in
   Clip's fusion or in its bare-op kernel would produce garbage
   before Softmax gets to see it.

Env hooks already added for the bisection:

- `ORT_WEBGPU_PREFERRED_LAYOUT={NHWC,NCHW}` — routes to
  `ep.webgpuexecutionprovider.preferredLayout`. Verified: swapping
  did NOT change the output.
- `ORT_DISABLE_OPTIMIZERS=name1,name2,...` — routes to
  `optimization.disable_specified_optimizers`. Verified:
  `ConvActivationFusion` did NOT change the output (profile still
  shows same 179 ops on browser-webgpu).
- `ORT_SMOKE_DUMP_LOGITS=1` — makes the smoke crate embed a
  compact per-run summary (nz/nan/min/max/head/at916/tail) in the
  `note` field of `SmokeResult`. The harness surfaces it via
  a `SMOKE_NOTE:` line on stdout.
- `WASI_NN_ORT_ALLOW_ARGMAX_MISMATCH=1` — turn the harness's
  correctness throw into a stderr note so the RUN:/BENCH: line
  still surfaces perf timings on a broken row.

XNNPACK row (259 CPU + 94 XNNPACK, argmax=916, argmax_value=
0.02782) is the correctness reference until this is fixed.

**Update — closed by ORT-wasm `0c79bff`.** The
`ORT_WEBGPU_FORCE_CPU_OPS` env hook (op-type-matched CPU forcing,
added to `browser_webgpu_execution_provider.cc::GetCapability`)
made the bisection possible: forcing each op to CPU one at a time
showed `Softmax` alone toggled argmax back to 916. Root cause was
in `src/execution_provider/softmax_kernel.cc`'s WGSL — the max-
reduction seed `-3.4028235e38` rounded to `-inf` at parse time
(f32::MAX = 3.4028234663852886e38, so `3.4028235e38` clamps to
`+inf`, negated to `-inf`); the subsequent
`sum = sum + exp(x - (-inf)) = exp(+inf) = +inf` saturated on
the first iteration, then `1/+inf = 0` zeroed the entire output.
Fix: seed `mx = X[base]` and start `i = 1`. Post-fix bench:

    PROFILE: file=... node_events=180 BrowserWebGpuExecutionProvider=179 CPUExecutionProvider=1
    BENCH:   provider=wasi-nn-ort-webgpu model=efficientnet_lite4
             argmax=916 argmax_value=0.02787983 ep_name=browser-webgpu

### Follow-up — XNNPACK EP not partitioning MobileNetV2 (FIXED)

Surfaced only after PROFILE: became real: the xnnpack-tree build's
profile for MobileNetV2 initially showed all 102 Node events on
`CPUExecutionProvider`, zero on `XnnpackExecutionProvider`, even
though EfficientNet-Lite4 on the same build partitions 94/353 ops
to XNNPACK.

Root cause: `ConvBase::IsOnnxNodeSupported` in ORT's XNNPACK EP
hard-gates on `SinceVersion() >= 11`:

    onnxruntime/core/providers/xnnpack/nn/conv_base.cc:331
      if (node_unit.SinceVersion() < 11) { break; }

MobileNetV2-7's fixture was generated from the `mobilenetv2-7.onnx`
zoo model at opset 7, and the .ort conversion in
`tests/fixtures/gen_mobilenetv2.py` preserved that opset. Every
Conv was rejected by the XNNPACK gate — the row was pretending to
measure XNNPACK acceleration but running on CPU EP.

Fix: ORT-wasm commit `bdae5f3` calls
`onnx.version_converter.convert_version(m, 11)` in the generator
right after load. Op semantics for Conv are identical opset 7
through opset 22, so this is a pure metadata bump — the
`tests/fixtures/mobilenetv2_reference.json` reference is
byte-identical after regeneration, and the .ort argmax stays 470.

Post-fix PROFILE: line for the xnnpack row on MobileNetV2:

    PROFILE: node_events=201
        CPUExecutionProvider=147 XnnpackExecutionProvider=54

All 54 Convs delegate to XNNPACK. The remaining 147 CPU events
are BatchNormalization-folded ops that XNNPACK EP doesn't support
(Add, Relu, GlobalAveragePool, Reshape, plus session-init and
memcpy events).
