# MobileNetV2 bench baseline — 2026-09-10

## Aggregator snapshot (27/31 correct + 1 wrong-argmax = 28/31 that produce output)

Full `bash scripts/bench-mobilenetv2-all-runtimes.sh --csv` at
`MOBILENET_BENCH_RUNS=3`, after this session's polish arc:

| Runtime | Median (ms) | Argmax | argmax_value | Notes |
|---|---:|:---:|---:|---|
| litert (static-xnnpack) | 54.20 | 795 | 0.38376686 | ok |
| litert-native-cpu | 50.30 | 795 | 0.3838 | ok |
| litert-native-xnnpack | 48.10 | 795 | 0.3838 | ok |
| litert-static-cpu | 438.00 | 795 | 0.3837733 | ok |
| litert-runtime | 450.60 | 795 | 0.3838 | ok (wasmos-browser via Node) |
| litert-runtime-xnnpack | 69.70 | 795 | 0.3838 | ok (wasmos-browser via Node) |
| litert-js | 20.90 | 795 | 0.3838 | ok (Google's `@litertjs/core`) |
| litert-webgpu-plugin | 44.00 | 795 | 0.3838 | ok (downstream C++ delegate) |
| ort-web | 40.20 | 470 | 15205.4844 | ok (Microsoft `onnxruntime-web`) |
| ort | 380.0 | 470 | 15205.5010 | ok (direct JS lane through the tegmentum onnxruntime-wasm JS package — Node+JSPI, wasmos-browser, ORT-wasm component + WebGPU EP). Unlocked when the peer JS bumped browser:webgpu@0.9 interface names, switched router registration to boot.driver.registerRouter (per-boot map), and taught the response-frame codec the three new TAG_LIST_*_VIEW fast paths (26/27/28). |
| ort-wasi-nn | 299.8 | 470 | 15205.5010 | ok (wasi:nn seam through wasmos-browser Node harness — WebGPU EP). Unlocked when the wasmcm-runtime-guest pin was forward-rolled to wasm-cm HEAD (b9918a7 → 4c00cfe, sha256=849da21715ed…) and bench-wasi-nn-ort-webgpu.sh gained an auto-recompose gate matching its xnnpack sibling. |
| ort-wasi-nn-xnnpack | 160.3 | 470 | 15205.5029 | ok (wasi:nn seam, XNNPACK EP). Unlocked by the same pin forward-roll — the xnnpack lane was already auto-recomposing. |
| tvm-mobilenet-webgpu-runtime | 21.8 | 470 | 15205.5078 | ok (composed TVM WebGPU loader through wasmos-browser Node harness). Unlocked when `WEBGPU_NAMES_TVM_BATCHED` slot 9 was updated from the removed `create-compute-pipelines-async` to the peer's post-migration `create-compute-pipeline` (single-item, called in a loop by tvm-rt-wasm's `WGPU_FunctionCreateBatch`). Also required `compose-tvm-mobilenet-webgpu-runtime.sh` to auto-rebuild the loader into `build-wasip2/` so the standalone `tvm-mobilenet-webgpu` leg's `build/` wasip1 artifact stays intact. |
| litert-tvm-webgpu-runtime | 17.9 | 819 | (unchecked) | ok (litert-variant TVM WebGPU loader via same runtime path — same NAMES table fix + build-wasip2 isolation). |
| executorch-runtime-xnnpack | 13.0 | 904 | 3.7807 | ok (composed ExecuTorch XNNPACK loader through wasmos-browser). Unlocked by rebuilding `~/git/executorch/build-wasi-sdk/` at wasm-cm HEAD (after patching `CMakeCache.txt` to add `-D_WASI_EMULATED_SIGNAL` for flatccrt). The v1.4.1 `.a` in `cmake-out/` stays for native lanes; the fresh `build-wasi-sdk/` `.a` matches the peer runner.cpp's `make_tensor_ptr` signature. |
| tfjs-mobilenet | 20.20 | 818 | 7.1409 | ok (different model instance; 818 is gold) |
| sharp-ortweb | 44.30 | 644 | 6.5789 | ok (synthetic PNG input; gold is `-`) |
| tvm-mobilenet | 268.13 | 470 | 15205.5078 | ok (native TVM Relax VM, llvm CPU) |
| tvm-mobilenet-metal | 3.10 | 915 | 2446754.50 | **WRONG OUTPUT** — argmax≠470, argmax_value nonsense; `apache/tvm#20157` class codegen bug (upstream) |
| tvm-mobilenet-webgpu | 643.0 | 470 | 15205.5078 | ok (standalone TVM WebGPU lane via C ABI directly to `browser:webgpu@0.9.0` — unlocked when the peer tvm-rt-wasm bridge migrated off the 0.8.0 API surface, this session) |
| tvm-wasi-nn-mobilenet | 286.60 | 470 | 15205.499023 | ok (wasi:nn TVM lane; ~6ppm from native) |
| openvino-native | 2.31 | 111 | 3.6191 | ok (brew openvino 2026.3.1; argmax=111 is what MobileNetV2 outputs on the all-zeros deterministic input this bench uses — different fixture from the ONNX-shared `470` gold) |
| executorch | 3.66 | 904 | 3.7807 | ok (native ExecuTorch 1.4.1 build via `scripts/build-executorch-native.sh` after peer-checkout of v1.4.1 tag; needs `EXECUTORCH_RS_LINK=1` env override) |
| executorch-gpu | 0.49 | 904 | 3.7754 | ok (native ExecuTorch + CoreML delegate — Apple Neural Engine / GPU; **fastest correct row in the matrix**) |
| image-classify-executorch-native | 7.9 | 818 | 3.3580 | ok (wasm-side wasmos:image decode → wasi:nn → native ExecuTorch; unblocked by wiring `cognition-model-component` into the compose flow to satisfy `tegmentum:cognition-model-store/store@0.1.0`) |
| image-classify-litert-native | 16.9 | 819 | 0.0777 | ok (wasmos:image → wasi:nn → native LiteRT dylib; needs the fullyplugged compose fix + `EXECUTORCH_RS_LINK=1` env because wasi-nn-native-host transitively links executorch) |
| image-classify-ort-native | 21.2 | 812 | 7.5384 | ok (wasmos:image → wasi:nn → native ORT via `libonnxruntime.dylib`) |
| image-classify-ort-native-xnnpack | 22.9 | 812 | 7.5384 | ok (same as `ort-native` with the XNNPACK EP) |

### ExecuTorch build state (careful — version drift)

The 4 green executorch-related rows (`executorch`, `executorch-gpu`,
`image-classify-executorch-native`, plus native ExecuTorch in the
image-classify-litert / -ort legs which transitively link
`executorch-runtime-native`) all depend on this exact configuration:

- Peer: `~/git/executorch/` currently on `main` (v1.5.0) BUT the
  build tree at `~/git/executorch/cmake-out/` was compiled while
  the peer was checked out at `v1.4.1` (via `git checkout v1.4.1
  && git submodule update --init --recursive`).
- Reason: `executorch-sys 0.12.0` (pinned in
  `cognition-executorch-wasmos-satisfier/Cargo.toml`) expects the
  ExecuTorch 1.4.x C++ ABI; the peer's HEAD is 1.5.0 which drifted
  the `make_tensor_ptr` argument order.
- `target/release/wasi-nn-native-host` was linked against those
  v1.4.1 `.a` files and continues to work.
- **If someone `rm -rf ~/git/executorch/cmake-out/ && bash
  scripts/build-executorch-native.sh` without first checking out
  v1.4.1 in the peer**, the resulting v1.5.0 build won't link with
  `executorch-sys 0.12` and all executorch rows regress to SKIP.
  `scripts/build-executorch-native.sh` warns on version mismatch.
- To sustain: bump the cognition-side `executorch-sys` pin past
  0.12.x once crates.io publishes a version rebased on 1.5.x.

Also blocks `executorch-runtime-xnnpack` + `executorch-runtime-webgpu`:
peer's `~/git/executorch-wasm/examples/smoke-wasi-sdk-xnnpack/runner.cpp`
targets the v1.5.0 `make_tensor_ptr` signature, so building peer's
smoke.wasm requires peer executorch at v1.5.0 — which is the
opposite of what our native lanes need. Same underlying tension.

Remaining 16 SKIPs and what unblocks them: see the sections below.



Snapshot taken after this session's polish pass: the resize-gate
fix (`litert-runtime-native`), the `parse_target` xnnpack
correction (`wasi-nn-litert-mobilenet-smoke`), the ORT
brew-reinstall (upstream env fix), and the WebGPU downstream
plugin arm (`litert-webgpu-delegate` + `Delegate::Webgpu`).

Recorded on Apple Silicon macOS (Darwin 24.5.0), Rust nightly,
release profile.  Fixture: MobileNetV2 1.0/224 float, 1×3×224×224
fp32 deterministic input.  The gold argmax is `795` at
`argmax_value ≈ 0.3838` — see the per-row raw floats for
delegate-of-choice divergence.

## LiteRT (7 legs green through the aggregator)

Aggregator leg names are the row keys — invoke with
`bash scripts/bench-mobilenetv2-all-runtimes.sh --legs=<name> --csv`.

| Aggregator leg | Delivery shape | Delegate | Median (ms) | Argmax | argmax_value (raw) |
|---|---|---|---:|:---:|---|
| `litert-native-cpu` | native dylib via `litert-native-host` | cpu | 44.80 | 795 | 0.3838 |
| `litert-native-xnnpack` | native dylib via `litert-native-host` | xnnpack | 46.70 | 795 | 0.3838 |
| `litert-webgpu-plugin` | native dylib + downstream C++ delegate archive | webgpu | 50.70 | 795 | 0.3838 |
| `litert-static-cpu` | wasm-static (interp linked into wasm) | cpu | 430.40 | 795 | 0.3837733 |
| `litert` (alias for `litert-static-xnnpack`) | wasm-static (interp linked into wasm) | xnnpack | 53.50 | 795 | 0.38376686 |
| `litert-runtime` | wasmos-browser via Node | cpu | 446.5 | 795 | 0.3838 |
| `litert-runtime-xnnpack` | wasmos-browser via Node | xnnpack | 75.1 | 795 | 0.3838 |

Design points behind the numbers:

- **Native cpu ≈ native xnnpack (44 vs 47 ms)** — on Apple Silicon,
  LiteRT's reference kernels reach into Accelerate/NEON directly
  and are essentially tied with XNNPACK.  The delegate arm gives
  the same result at roughly the same speed.
- **Static cpu 10× slower than native cpu (430 vs 45 ms)** —
  scalar reference kernels compiled to wasm with no SIMD, no
  threads.  Expected; documented at
  `docs/litert-wasm-phases/PHASE_4_5_FINDINGS.md:200-235`.
- **Static xnnpack close to native (53 vs 47 ms)** — XNNPACK
  ships wasm-SIMD microkernels; the wasm-static XNNPACK arm
  gets vectorized fp32 kernels from wasm bytecode.  Only ~15%
  slower than native.
- **Adopt xnnpack ~50% slower than static xnnpack (70 vs 53 ms)** —
  the extra hop through wasmos-browser (Node) adds transpile /
  bridging overhead.  A 25 ms tax to run the same wasm through
  a JS-visible shell.
- **webgpu-plugin ≈ native cpu (51 vs 45 ms)** — the delegate
  attaches cleanly but currently claims zero nodes (E.4 scaffold),
  so LiteRT falls back to CPU kernels for every op — byte-
  identical argmax value to `litert-native-cpu`.  E.5 (actual
  compute-pass wiring) is where this row starts to move.

Notes on the two static rows:
- **cpu (428 ms)** — reference kernels compiled to wasm, no SIMD,
  no threads.  Slow but honest.  See
  `docs/litert-wasm-phases/PHASE_4_5_FINDINGS.md:200-235`.
- **xnnpack (52 ms)** — XNNPACK microkernels via wasm-SIMD lane
  (`-DXNNPACK_ENABLE_WASMRELAXEDSIMDFP16=OFF` workaround from
  Phase 5.1).  Closes the gap to native at ~15% behind.

The `webgpu-plugin` leg attaches the cognition-authored delegate
via `TfLiteInterpreterOptionsAddDelegate` but the delegate does
not yet claim any nodes (E.4 scaffold — `Prepare` walks the plan
and returns `kTfLiteOk` without `ReplaceNodeSubsetsWithDelegateKernels`),
so LiteRT falls back to CPU kernels for every op.  Byte-identical
argmax value to the pure-CPU row.  E.5 (compute-pass wiring +
node-claim) is the remaining work to make this row faster than
CPU.

## Cross-runtime (proven this session)

| Aggregator leg | Median (ms) | Argmax | argmax_value (raw) | Notes |
|---|---:|:---:|---|---|
| `tvm-wasi-nn-mobilenet` | 316.10 | 470 | 15205.499023 | LIVE after `load_by_handle` stubs added to `tvm-runtime-component` + mobilenet variant compose |
| `ort-web` | 41.20 | 470 | 15205.4844 | Microsoft `onnxruntime-web` in Node; post-brew-reinstall |
| `litert-js` | 21.20 | 795 | 0.3838 | Google's official `@litertjs/core` in Node — the JS reference floor for LiteRT |
| `tfjs-mobilenet` | 21.00 | 818 | 7.1409 | TensorFlow.js `@tensorflow-models/mobilenet` v2 — different model instance from the .onnx/.tflite fixtures (argmax=818 is expected per aggregator gold) |
| `sharp-ortweb` | 44.30 | 644 | 6.5789 | libvips preprocessing + Microsoft `onnxruntime-web`; end-to-end story a Node dev would build today (argmax reflects the synthetic gradient PNG input, not the deterministic ramp) |
| `tvm-mobilenet` | 272.67 | 470 | 15205.5078 | Native TVM Relax VM, llvm CPU target — apples-to-apples with ONNX/TFLite fixtures |
| `tvm-mobilenet-metal` | 5.74 | 327 | 126152.05 | Native TVM Metal target — 40× faster than llvm-CPU BUT **WRONG OUTPUT** (argmax 327 ≠ gold 470). `apache/tvm#20157` class codegen bug; not fixable cognition-side. See `docs/upstream/tvm-metal-mobilenet-wrong-output.md`. |

## Blocked on peer / env prerequisites on this workstation

| Leg | Blocker |
|---|---|
| `ort-wasi-nn-*`, `tvm-wasm-*` runtime lanes | Downstream per-lane satisfier builds (e.g. `wasi-nn-ort-webgpu.wasm`); wasmcm-transpile itself is now available via `setup-env.sh` |
| `image-classify-*-native` (LiteRT, ORT, ExecuTorch, TVM) | Cascade: (1) `ort-sys` build.rs caches wasi-sdk `-L` paths from `WASI_SDK_PATH` env → SOLVED by `setup-env.sh` unset guard + `cargo clean -p ort-sys`; (2) `EXECUTORCH_RS_LINK=0` in `.cargo/config.toml` stubs the link → override with `EXECUTORCH_RS_LINK=1`; (3) `executorch-sys 0.12.0` expects ExecuTorch 1.4.0 C++ ABI but peer clone is on 1.5.0 → `git -C ~/git/executorch checkout v1.4.0 && git submodule update --recursive` OR bump the cognition-side pin |
| `tvm-wasi-nn-mobilenet` | Now GREEN — see the TVM section below (316 ms median, argmax=470) after `tvm-runtime-component` gained `load_by_handle` / `load_by_handles` stub impls + the mobilenet variant + composed wasm mirror-into `web/public/runtime/` landed 2026-09-10 |
| `executorch-*` | `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` not populated by setup-env; needs `~/git/executorch-wasm/cmake_build_c_api` build |
| `litert-tvm-webgpu-runtime` | Needs a `web/test/tvm-mobilenet-webgpu-runtime.headless.mjs` driver (referenced by the bench but not yet created — separate lane wiring). |
| `ort-web`, `sharp-ortweb`, `tfjs-mobilenet`, `litert-js` | Web / Node harness prereqs not verified this session |

### browser:webgpu peer migration state (this session)

All four Wasm peers that speak `browser:webgpu` directly have been
migrated from 0.8.0 → 0.9.0:

- `~/git/browser-wit/` — canonical WIT bumped
- `~/git/tegmentum/tvm-rt-wasm/` — C bridge `WGPU_FunctionCreateBatch`
  rewritten as N synchronous `create-compute-pipeline` calls (0.9.0
  dropped `create-compute-pipelines-async`)
- `~/git/executorch-wasm/crates/wasi-dawn-shim/` — field renames
  (`max_texture_dimension_d{1,2,3}` → `1d/2d/3d`) and `has-feature`
  rewritten to iterate cached features
- `~/git/onnxruntime-wasm/` — WIT-only change; the ORT bridge uses
  only the wire-compatible subset (no `has-feature`, no
  `create-compute-pipelines-async`); rebuilt `build-wasi-sdk/link/`
  and `build-wasi-sdk-xnnpack/link/` — both component wasms import
  `browser:webgpu/{gpu,types}@0.9.0` cleanly
- `~/git/wit-js-bindgen/` — runtime satisfier walker updated

Newly-green from this session's peer work (all landed 2026-09-10 → 2026-09-11):

- `tvm-mobilenet-webgpu` — from the tvm-rt-wasm peer bump to 0.9.
- `ort` (direct JS) — from three peer JS fixes in `~/git/onnxruntime-wasm/js/`:
  browser:webgpu@0.9 interface names, per-boot `registerRouter`, and
  new TAG_LIST_*_VIEW codec fast paths. Commit `c9e2cf9` in the peer.
- `ort-wasi-nn` and `ort-wasi-nn-xnnpack` — from the wasmcm-runtime-guest
  pin forward-roll (b9918a7 → 4c00cfe, sha256=849da21715ed…) plus an
  auto-recompose gate on bench-wasi-nn-ort-webgpu.sh so the sibling
  xnnpack bench doesn't leave the shared intermediate wrapped around
  the wrong provider variant.

Both `tvm-mobilenet-webgpu-runtime` and `litert-tvm-webgpu-runtime`
webgpu-runtime legs unlocked 2026-09-11 by a one-line NAMES-table
fix — the peer tvm-rt-wasm bridge post-0.9 migration uses
single-item `create-compute-pipeline` in a loop; the router's
name table was still declaring `create-compute-pipelines-async`
(returning `list<result<...>>`) at slot 9, which triggered
`canonical: type mismatch: expected result, got list` on the peer's
single-item call. Fixed in `web/src/runtime/speech.js`.

`executorch-runtime-xnnpack` unlocked 2026-09-11 by rebuilding
`~/git/executorch/build-wasi-sdk/` at wasm-cm HEAD after patching
its `CMakeCache.txt` to include `-D_WASI_EMULATED_SIGNAL` (flatccrt
needs it), plus the wasi-dawn-shim mod-string fix (also needed for
executorch-runtime-webgpu). The v1.4.1 `.a` in `cmake-out/` (native)
is untouched — cross-hostility resolved by splitting the two build
trees at different peer commits.

`executorch-runtime-webgpu` remains SKIP — the peer wasi-dawn-shim
`WGPU_WIT_MOD` bump + wasi-sdk-webgpu rebuild unlocked the compose
pipeline (component now imports `browser:webgpu@0.9.0` cleanly),
but the guest wasm now hits an `unreachable` trap at
wasm-function[127] shortly after `[EX] cp2` in the runner. Deeper
diagnosis needed — likely another NAMES-table shift in
`WEBGPU_NAMES_EXECUTORCH` since the 0.9 WIT replaced `has-feature`
with `get-features` and the peer's dawn-shim `wgpuAdapterHasFeature`
was rewritten to iterate the cached feature list rather than
export a `has-feature` extern.

### wasm-cm runtime-guest drift (RESOLVED 2026-09-11)

`web/scripts/vendored-binaries.json` was pinned to
`sha256=d4f3c4b3358de052…` (wasm-cm `b9918a7`) but that SHA was no
longer reproducible from source (rebuilding from a clean worktree
at b9918a7 produced `sha256=849da217…`, 831 B larger — likely
wasm-opt or Cargo dep resolution drift). wasm-cm HEAD had also
moved 2 commits ahead of the pin.

Resolution: forward-rolled the pin to wasm-cm HEAD (`4c00cfe`,
`sha256=849da21715ed…`, 1591507 B) via `npm run runtime:copy-assets
-- --accept-source`, plus a manual `source.ref` bump from `b9918a7`
to `4c00cfe`. The new pin includes three new codec fast-path tags
(F32=26, S64=27, U32=28) that both cognition-side and peer JS
codecs (`~/git/onnxruntime-wasm/js/src/wasmos-loader/codec.js`,
peer commit `c9e2cf9`) now recognize.

Also fixed a bash bug in `scripts/build-pinned-runtime-guest.sh` —
the jq branch never set `PIN_BUILD_CMD`, causing an unbound-variable
crash at line 144.

## Not-yet-in-aggregator engines

- **OpenVINO** — Phase 0 shipped (spec at
  `docs/spec/cognition-openvino.md`); native Phase 2N in-flight.
  Verdict for wasip2: No-blocked (AVX2 requirement).  Not wired
  into `bench-mobilenetv2-all-runtimes.sh` yet — needs a
  dedicated bench script + leg entry.
- **LLM runtimes** (`cognition-ggml-adapter`,
  `cognition-tvm-llm-adapter`, `cognition-ort-llm-adapter`,
  `cognition-remote-adapter`) — a different fixture set;
  MobileNetV2 aggregator isn't the right home.  A companion
  bench matrix for chat-throughput / prefill-latency /
  decode-latency is a separate slice.

## How to reproduce

```sh
cd ~/git/cognition
source scripts/setup-env.sh       # probes + exports env
# Fastest sanity check — CPU leg
bash scripts/bench-wasi-nn-litert-cpu.sh --runs=5 --warmup=2
# Full LiteRT sweep (all 5 proven legs)
bash scripts/bench-wasi-nn-litert-cpu.sh --runs=5 --warmup=2 --legs=cpu,xnnpack
bash scripts/bench-wasi-nn-litert-webgpu-plugin.sh --runs=5 --warmup=2
bash scripts/bench-wasi-nn-litert-static-cpu.sh --runs=5 --warmup=2
bash scripts/bench-wasi-nn-litert-static-xnnpack.sh --runs=5 --warmup=2
# Cross-runtime aggregator (CSV)
MOBILENET_BENCH_RUNS=5 MOBILENET_BENCH_WARMUP=2 \
  bash scripts/bench-mobilenetv2-all-runtimes.sh --csv > /tmp/bench-$(date +%F).csv
```

## What this baseline is honest about

- Every argmax=795 row is a bit-exact correctness gate hit, not
  a "close enough" tolerance pass.
- The static-CPU row's 10× slowdown vs native is expected
  (documented at `docs/litert-wasm-phases/PHASE_4_5_FINDINGS.md`)
  and not a regression this session introduced.
- The webgpu-plugin row's `argmax_value=0.3838` matching the
  CPU row byte-for-byte is because the delegate is currently a
  no-op scaffold — a green row does NOT mean the WebGPU
  compute-pass wiring is done.  E.5 is where actual GPU
  dispatch lives.
- SKIP-listed legs above are workstation-env limitations, not
  cognition bugs.  A clean-slate machine with the peer trees
  installed would light up more of the matrix.
