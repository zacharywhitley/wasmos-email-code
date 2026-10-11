# Bench howto — the ORT wasi:nn adopt rows

Two aggregator rows share a compose pipeline but come from two
distinct ORT-wasm binaries:

| Row                        | Binary                                             | EP env         |
| -------------------------- | -------------------------------------------------- | -------------- |
| `wasi-nn-ort-webgpu`       | `~/git/onnxruntime-wasm/build-wasi-sdk/link/…`     | browser-webgpu (default) |
| `wasi-nn-ort-xnnpack`      | `~/git/onnxruntime-wasm/build-wasi-sdk-xnnpack/link/…` | `ORT_EP=xnnpack` |

They live off different ORT-wasm build trees because the xnnpack
tree's `EXTENDED_MINIMAL_BUILD=ON + USE_XNNPACK=ON` config traps in
`SessionState::SessionState` on the browser-webgpu-EP path. See
[`docs/upstream/ort-xnnpack-wasi-build-blocker.md`](./upstream/ort-xnnpack-wasi-build-blocker.md)
for the trace and the residual single-binary-support blocker.

## Fresh-clone flow (one-time setup)

Assume:
- cognition at `~/git/cognition`
- onnxruntime-wasm at `~/git/onnxruntime-wasm` (peer's tree)
- wasm-cm at `~/git/wasm-cm` (peer's tree)
- wit-js-bindgen at `~/git/wit-js-bindgen` (peer's tree)
- wit-bindgen-rt-0.44-jspi at `~/git/wit-bindgen-rt-0.44-jspi` (sibling dep for wasm-cm builds)
- wasi-sdk at `~/wasi-sdk` (`brew install wasi-sdk` on macOS)

### 1. Runtime-guest (pinned)

```bash
bash scripts/build-pinned-runtime-guest.sh
```

Reconstitutes `web/public/runtime/wasmcm_runtime_guest.wasm` at the
`web/scripts/vendored-binaries.json` pin. Reruns are idempotent
(the script builds only if content-drifted from the pin).

### 2. ORT-wasm binaries (two variants)

Both trees start from the same submodule + patch stack:

```bash
cd ~/git/onnxruntime-wasm
git submodule update --init --recursive --depth=1 onnxruntime
bash patches/apply.sh
```

**Variant A — browser-webgpu row:**

```bash
mkdir -p build-wasi-sdk && cd build-wasi-sdk
cmake ../onnxruntime/cmake \
  -DCMAKE_TOOLCHAIN_FILE="$HOME/wasi-sdk/share/cmake/wasi-sdk-p2.cmake" \
  -DCMAKE_BUILD_TYPE=Release \
  -Donnxruntime_MINIMAL_BUILD=ON \
  -Donnxruntime_DISABLE_EXCEPTIONS=ON \
  -Donnxruntime_DISABLE_RTTI=ON \
  -Donnxruntime_DISABLE_CONTRIB_OPS=ON \
  -Donnxruntime_BUILD_SHARED_LIB=OFF \
  -Donnxruntime_USE_BROWSER_WEBGPU=ON \
  -G Ninja
ninja onnxruntime_common onnxruntime_framework onnxruntime_graph \
      onnxruntime_lora onnxruntime_mlas onnxruntime_optimizer \
      onnxruntime_providers onnxruntime_session onnxruntime_util \
      onnxruntime_flatbuffers onnx onnx_proto \
      libprotobuf-lite re2
cd .. && bash link.sh --with-ep
```

**Variant B — xnnpack row:**

```bash
mkdir -p build-wasi-sdk-xnnpack && cd build-wasi-sdk-xnnpack
cmake ../onnxruntime/cmake \
  -DCMAKE_TOOLCHAIN_FILE="$HOME/wasi-sdk/share/cmake/wasi-sdk-p2.cmake" \
  -DCMAKE_BUILD_TYPE=Release \
  -Donnxruntime_MINIMAL_BUILD=ON \
  -Donnxruntime_EXTENDED_MINIMAL_BUILD=ON \
  -Donnxruntime_DISABLE_EXCEPTIONS=ON \
  -Donnxruntime_DISABLE_RTTI=ON \
  -Donnxruntime_BUILD_SHARED_LIB=OFF \
  -Donnxruntime_USE_BROWSER_WEBGPU=ON \
  -Donnxruntime_USE_XNNPACK=ON \
  -G Ninja
ninja onnxruntime_common onnxruntime_framework onnxruntime_graph \
      onnxruntime_lora onnxruntime_mlas onnxruntime_optimizer \
      onnxruntime_providers onnxruntime_providers_xnnpack \
      onnxruntime_session onnxruntime_util onnxruntime_flatbuffers \
      onnx onnx_proto libprotobuf-lite re2 XNNPACK microkernels-prod \
      pthreadpool cpuinfo
cd .. && bash link.sh --with-ep --with-xnnpack-ep
```

## Running the benches

Both bench scripts lazy-recompose their variant if the composed
`web/public/runtime/*.runtime.wasm` is stale relative to the ORT binary
or the smoke crate. First-run recompose is ~30s; subsequent runs
skip it.

```bash
# WebGPU row (~500ms cold, ~300ms warm)
INFLECT_INNER_RUNS=4 bash scripts/bench-wasi-nn-ort-webgpu.sh

# XNNPACK row (~270ms cold, ~140ms warm)
INFLECT_INNER_RUNS=4 bash scripts/bench-wasi-nn-ort-xnnpack.sh
```

`INFLECT_INNER_RUNS=N` runs `1 cold + (N-1) warm` in one guest
subprocess so the warm-median is measured after session cache is
primed. Without it the harness runs a single cold-only measurement.

## Bench env knobs

| Env                            | Effect                                                                     |
| ------------------------------ | -------------------------------------------------------------------------- |
| `INFLECT_BENCH_RUNS=N`         | Number of outer-loop iterations. Default 5. Combine with `INFLECT_INNER_RUNS` for warm-median. |
| `INFLECT_INNER_RUNS=N`         | Per-outer-run: 1 cold + (N-1) warm in same guest subprocess.               |
| `INFLECT_BENCH_COLD_OF_DAY=1`  | Page-cache purge + GPU-idle-verified cold. Tighter cold numbers.           |
| `INFLECT_SKIP_COMPOSE=1`       | Skip the lazy-recompose gate (repeat runs).                                |
| `ORT_EP=<name>`                | Guest-side EP selection (browser-webgpu \| xnnpack). Bench wrappers set this. |
| `WASI_NN_ORT_PROVIDER_TAG`     | Aggregator row identity in the BENCH: line. Bench wrappers set this.       |
| `WASI_NN_ORT_COMPOSED_NAME`    | Override the composed .wasm filename the harness loads.                    |
| `ORT_WASM_RT`                  | Override ORT-wasm binary path (used by compose scripts).                   |
| `ORT_XNNPACK_BINARY`           | Override xnnpack-variant ORT binary path (`bench-wasi-nn-ort-xnnpack.sh`). |
| `WASM_CM_ROOT`                 | wasm-cm root for compose (`wasmcm-transpile` binary path).                 |
| `RUNTIME_GUEST_RAW`            | Override the runtime-guest wasm the compose transpile embeds.              |
| `RUNTIME_GUEST_ACCEPT_DRIFT=1` | Bypass the runtime-guest drift check. **Poisons bench output** — see below.|

## Runtime-guest drift — the silent-poison trap

`web/scripts/vendored-binaries.json` pins the wasm-cm runtime-guest
to a specific SHA. When peer's `~/git/wasm-cm` HEAD moves forward
(and it does), the compose script's built-in drift check catches the
delta and refuses. `RUNTIME_GUEST_ACCEPT_DRIFT=1` bypasses the
check, and the resulting composed .wasm loads a runtime-guest whose
ABI shape may not match cognition's wit-js-bindgen loader — the
symptom is a cryptic `wasmcm_call_export_v2: memory access out of
bounds` at bench time. See
[`docs/upstream/ort-xnnpack-wasi-build-blocker.md`](./upstream/ort-xnnpack-wasi-build-blocker.md)
for the full trace of the last time that happened.

**Use `scripts/build-pinned-runtime-guest.sh`, not
`RUNTIME_GUEST_ACCEPT_DRIFT=1`.**

The `scripts/git-hooks/pre-push` hook catches this before a push
lands. Install once with:

```bash
bash scripts/install-git-hooks.sh
```

Idempotent — safe to re-run after cloning. Symlinks the hook so
future updates land automatically. Bypass with `git push --no-verify`
if you know what you're doing (typically only when landing a
`vendored-binaries.json` bump).

## wasi-rs dist drift — the second silent-poison trap

Same class as the runtime-guest drift: `~/git/wasi-rs/dist/` holds
5 componentized shim `.wasm`s (io, cli, clocks, filesystem, random)
that `compose-runtime.sh` reads. Peer's wasi-rs HEAD moves forward
faster than cognition's compose expects, and the failure modes are:

- **WIT tag bump** (wasi-rs `f3433b8` bumped exports @0.2.3 → @0.2.6).
  Cognition's wasi-stack composition (now
  `scripts/plan-composition/wasi-stack/pipeline.wac`) targets @0.2.3
  and refuses to compose against a @0.2.6 shim dist, error:
  `unknown export wasi:io/streams@0.2.3`.
- **Silent semantic changes** (wasi-rs `c10b4ac` added the
  `descriptor.write → fs-pwrite` routing). Older builds accepted
  writes but never hit our fs-write primitive — surfaces as
  `ep_registered=unknown` on the ORT bench BENCH: line rather than
  any hard failure.

Fix:

```bash
bash scripts/build-pinned-wasi-rs.sh          # rebuild + sync
bash scripts/build-pinned-wasi-rs.sh --check  # verify dist matches pin
```

Reconstitutes each wasi-rs dist artifact from a `git worktree add`
at commit `c10b4ac` (last pre-@0.2.6-bump commit that carries the
descriptor.write fix). Byte-exact SHA verification against pins
baked into the script — surfaces reproducibility drift as an error
rather than silently propagating a divergent build.

Pre-push hook (see above) runs `--check` for both pinned trees
(runtime-guest + wasi-rs). Both must pass before a push is allowed.

## Guest telemetry channel (`/scratch/*`)

Bench harness mounts a per-run `mkdtemp()` at `/scratch` with
`readWrite: true` in the `fsProvider`. The ORT-wasm guest writes a
`{"ep":"…","registered":…}` JSON blob to `/scratch/ort-status.txt`
at `session::load` via raw `open()`/`write()`/`close()`, and the
harness reads it into `ep_name=… ep_registered=…` fields on the
RUN: line + BENCH: line.

**Reusable pattern for other adopt harnesses** that want their own
guest telemetry:

1. `import { mkdtemp } from 'node:fs/promises'` +
   `const SCRATCH_DIR = await mkdtemp(join(tmpdir(), 'my-bench-scratch-'))`
   at module top.
2. Add `{ virtualPath: '/scratch', hostPath: SCRATCH_DIR, readWrite: true }`
   to the `fsProvider` mount list in `configureRuntimePipeline`.
3. Guest opens `/scratch/<my-file>` for write using raw
   `open()`/`write()`/`close()` (not `fopen()`/`fclose()` — libc
   stdio buffering under wasi-p2 doesn't reliably flush at fclose).
4. Bench harness reads the file post-run, cleans up with
   `rm(SCRATCH_DIR, { recursive: true })`.

Depends on:

- `wasi-fs-impl.js` `readWrite: true` mount support (cognition
  commit `7f92ee2`).
- `speech.js` primitives router `fs-write`/`fs-pwrite` delegation
  (same commit).
- `wasi-fs-impl.js` flush-on-write (cognition commit `0eed38e`) —
  wasi-libc-p2's `close(fd)` doesn't propagate to `fs-close`, so
  batched-flush-on-close would silently lose bytes.
- Fresh wasi-rs dist at pin `c10b4ac` (see "wasi-rs dist drift"
  above) — earlier builds don't have the `descriptor.write →
  fs-pwrite` routing.

## Multi-model coverage

The harness supports switching the fixture via env:

| Env                       | Default        | Effect                                                   |
| ------------------------- | -------------- | -------------------------------------------------------- |
| `WASI_NN_ORT_MODEL`       | `mobilenetv2`  | Fixture stem — reads `<name>.ort` + `<name>_sample.bin`  |
| `WASI_NN_ORT_ARGMAX`      | `470`          | Reference argmax the harness asserts on                  |
| `WASI_NN_ORT_PROVIDER_TAG`| `wasi-nn-ort-webgpu` | Aggregator row identity on the BENCH: line         |

Fixture set (from `~/git/onnxruntime-wasm/tests/fixtures/`):

| Model                | Size    | Argmax | Wrapper                                    |
| -------------------- | ------- | ------ | ------------------------------------------ |
| `mobilenetv2`        | ~14 MB  | 470    | `bench-wasi-nn-ort-webgpu.sh` (default)    |
| `efficientnet_lite4` | ~50 MB  | 916    | `bench-wasi-nn-ort-efficientnet.sh`        |
| `mnist_lenet`        | ~32 KB  | (n/a)  | (fixture present, harness wire pending)    |

**Caveat — EfficientNet-Lite4 currently trips a shared OOB** with
the (deferred) session-profiling file-writer path — `basic_ostream::
sentry::sentry` OOBs from inside `SessionState::FinalizeSessionState`'s
logging destruction chain. MobileNetV2 doesn't trip it because its
smaller graph (~66 nodes vs ~183 for EfficientNet) doesn't emit
enough log lines to reach the destructor path. Same trap the
attempted `patches/0011` profiler-ofstream fix hit — full trace in
`docs/upstream/ort-session-profiling-scout.md`. The parametrization
+ wrapper is landed so re-benching EfficientNet is a one-liner
once the OOB is resolved upstream.

## Confirmed numbers (2026-08-25/26, M17.11 setup)

```
BENCH: provider=wasi-nn-ort-webgpu   cold=456.9ms warm-median=292.6ms argmax=470
BENCH: provider=wasi-nn-ort-xnnpack  cold=272.8ms warm-median=138.8ms argmax=470
```

Both `warm_samples=4 warm_low_confidence=false`. XNNPACK warm
speedup over WebGPU: 2.1×. XNNPACK delegation confirmed via
trap-pattern (task #483) — `ORT_EP=""` traps in SessionState,
`ORT_EP=xnnpack` succeeds; if XNNPACK were silent CPU fallback,
empty EP would also succeed.
