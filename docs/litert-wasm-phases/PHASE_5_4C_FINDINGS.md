# Phase 5.4c findings — ExecuTorch-wasm WebGPU pathway reference for LiteRT delegate

**Peer-reference agent.** Extracts the WebGPU integration pattern the
ExecuTorch-wasm peer effort (`~/git/executorch-wasm/`) has landed, so
Phase 5.4 of the LiteRT integration can copy it where the shape carries
over and consciously diverge where it doesn't. No runtime code was
modified. All ExecuTorch, ExecuTorch-wasm, LiteRT, and cognition trees
were treated read-only per task discipline.

Companion notes:
- Phase 5.4a — upstream LiteRT WebGPU delegate probe (peer, `docs/PHASE_5_4A_FINDINGS.md`).
- Phase 5.4b — cognition-side `browser:webgpu@0.8.0` adopt wiring analysis (peer).

---

## 1. Executive summary

ExecuTorch-wasm's WebGPU pathway is **work-in-progress, structurally
complete through link, run-end blocked only on a browser:webgpu
satisfier compose step** (not on new C++). The pattern that got them
there is transferable to LiteRT at three levels, and not at one:

- **Transferable (architecture).** Two-layer ADR-0004 split — a
  Layer-1 primitive that carries a `delegate` selector and a variant-
  agnostic Layer-2 satisfier that never imports `browser:webgpu`
  directly — copies over intact. LiteRT already has the mirror-shape.
- **Transferable (build discipline).** wasi-sdk toolchain wrapper +
  numeric-ordered `patches/` + a `scripts/build-wasi-sdk-webgpu.sh`
  sidecar to the CPU-arm build + whole-archive linking of the
  backend TU + late-satisfied browser:webgpu imports via
  `-Wl,--allow-undefined` + `wasm-tools component embed/new` +
  `wac plug` composition against a satisfier. Every step is a direct
  template for the LiteRT WebGPU lane.
- **Transferable (WIT posture).** `browser:webgpu@0.8.0` is the
  canonical target. Where the WIT lacked surface (query sets,
  adapter/device introspection, full 31-field `limits`), the peer
  extended browser-wit rather than approximated in the shim — this
  matches the user's stored "WIT extensions > emulation" directive.
- **Not transferable (the shim itself).** ExecuTorch's WebGPU backend
  is Dawn-shaped C++ (calls `wgpu*()` against `<webgpu/webgpu.h>`), so
  the peer wrote a **wasi-dawn-shim** that maps Dawn's C ABI onto
  `browser:webgpu@0.8.0`. LiteRT's GPU delegate is not Dawn-shaped;
  its native GPU delegate wraps OpenCL/Vulkan/Metal through TFLite's
  own dispatch classes. The shim technique carries over; the
  *specific* Dawn C header does not. LiteRT will need a shim of its
  own or (if the LiteRT WebGPU delegate itself has a smaller surface)
  a direct wit-bindgen-consuming rewrite.

**Verdict.** The ExecuTorch pattern is a strong template — a
production-close reference for every mechanical step (build wiring,
patch shape, link posture, component compose, satisfier compose).
The GPU-facing shim body itself is ExecuTorch-specific. LiteRT WebGPU
is **template-ready but not turnkey**: reuse the frame, write the
new shim.

---

## 2. ExecuTorch-wasm WebGPU inventory

Reference paths under `~/git/executorch-wasm/`.

### 2.1 Build scripts

- `scripts/build-wasi-sdk-webgpu.sh` — the WebGPU-lane build recipe.
  Sidecar to `scripts/build-wasi-sdk.sh` (portable-ops), reuses the
  same `cmake/wasi-sdk-toolchain.cmake` wrapper, flips
  `EXECUTORCH_BUILD_WEBGPU=ON`, hands the widened WebGPU CMakeLists a
  `-DWASI_DAWN_SHIM_DIR=<abs>` pointing at
  `crates/wasi-dawn-shim/`. XNNPACK stays OFF (WebGPU is the tested
  backend, not additive on top). Target list adds
  `webgpu_backend`, `vulkan_schema` (webgpu links it for the VK00
  FlatBuffer schema the AOT partitioner emits), and
  `wasi_dawn_shim`. Verify step: `llvm-objdump -h` confirms the
  three critical `.a` files (`libexecutorch_core.a`,
  `libwebgpu_backend.a`, `libwasi_dawn_shim.a`) are wasm-format.

### 2.2 Patches (ExecuTorch tree)

- `patches/0011-webgpu-cmake-wasi-dawn-shim.patch` — the one
  WebGPU-specific patch. Three hunks to
  `backends/webgpu/CMakeLists.txt`:
  - (a) Wrap the native Dawn integration
    (`find_package(Threads REQUIRED)` + `find_package(Dawn REQUIRED)`
    + the Metal/pthread link block) in `if(NOT WASI)`; on WASI swap
    for `add_subdirectory("${WASI_DAWN_SHIM_DIR}" ...)` +
    `target_link_libraries(webgpu_backend PRIVATE wasi_dawn_shim)`.
    Structurally parallel to upstream PR #21133's Emscripten
    `--use-port=emdawnwebgpu` block.
  - (b) Keep `target_compile_options(webgpu_backend PRIVATE
    -fexceptions)` on ALL targets (not gated on !WASI). The WebGPU
    runtime uses `throw std::runtime_error(...)` extensively
    (200+ sites) inside `try { ... } catch { return Error::Internal; }`
    blocks. `-fexceptions` as a per-target override wins over the
    toolchain-global `-fno-exceptions`; unresolved `__cxa_*` /
    `_Unwind_*` symbols are satisfied by abort-stubs in the consumer
    (see 2.4).
  - (c) Widen the `install(TARGETS ... EXPORT ExecuTorchTargets)`
    block so `wasi_dawn_shim` joins the same export set (formality
    only; the wasi build consumes `.a` files direct from the build
    tree).
- `patches/0001-0003` — non-WebGPU wasi-widen patches (`__assert_fail`
  guard, top-level CMakeLists wasm-gate widen, threadpool
  `pthread_atfork` guard). Required as prerequisites for any
  wasi-sdk build, WebGPU or not. `build-wasi-sdk-webgpu.sh` applies
  them idempotently before 0011.
- `patches/0004-0010` — XNNPACK / cpuinfo / pthreadpool submodule
  patches. Not applied by the WebGPU build (XNNPACK subdirectory not
  added), but the applier tolerates missing trees.

### 2.3 wasi-dawn-shim crate

- `crates/wasi-dawn-shim/` — 1504-line C shim + 647-line trimmed Dawn
  header + hand-authored WIT world. Layout:
  - `include/webgpu/webgpu.h` — Dawn C API trimmed to ExecuTorch's
    45-function usage set (grep-verified against
    `~/git/executorch/backends/webgpu/runtime/`).
  - `src/webgpu_impl.c` — every `wgpu*()` function implemented as
    canonical-ABI marshalling into a hand-written
    `__attribute__((import_module("browser:webgpu/gpu@0.9.0")))`
    extern. No wit-bindgen build dep — the extern declarations are
    hand-written so the shim vendors straight into the ExecuTorch
    WebGPU backend link line. Handle model: every Dawn opaque
    `WGPUFoo` is a `shim_handle*` heap wrapper carrying the WIT i32
    own-handle, so Release paths share a dtor and can carry kind-tag
    debug info out-of-line. Future/callback shape: synthesizes
    Dawn's Future+Wait model on top of sync WIT calls (mint
    monotonic future IDs, fire callbacks inline).
  - `wit/world.wit` — `world wasi-dawn-shim { import
    browser:webgpu/gpu@0.9.0; import browser:webgpu/types@0.9.0; }`.
    Mirrors `~/git/onnxruntime-wasm/wit/world.wit` M17.1c posture.
  - `wit/deps/browser-webgpu/webgpu.wit` — vendored browser-wit
    (v0.8 additive, up to commit `3d05984` which widened `limits` to
    all 31 spec fields).
  - `CMakeLists.txt` — builds `libwasi_dawn_shim.a` under wasi-sdk;
    exposes `<webgpu/webgpu.h>` on
    `INTERFACE_INCLUDE_DIRECTORIES` so the WebGPU backend TUs
    include it unmodified.
  - `test/shim_smoke.c` — init + buffer round-trip + compute
    dispatch + adapter/device introspection + query-set exercise.
    Structural gate: `wasm-tools print ... | grep 'import
    "browser:webgpu'` → 36 canonical imports.

Coverage totals: **40 direct WIT imports, 5 local Dawn-only wrappers,
0 stubs remaining** (after the 589b777 + 3d05984 additive WIT batch
landed).

### 2.4 Smoke consumer

- `examples/smoke-wasi-sdk-webgpu/CMakeLists.txt` — builds
  `smoke.wasm` (runner.cpp + eh_stubs.cpp), whole-archive-links
  `libexecutorch.a` + `libportable_ops_lib.a` + `libwebgpu_backend.a`,
  then plain-links the extensions + `libwasi_dawn_shim.a` +
  `-lwasi-emulated-mman`. Uses `-Wl,--allow-undefined` because the
  WIT-import externs from the shim stay unresolved at core-wasm link
  time (they resolve at component-encode time). Emits a plain core
  wasm module via `SHELL:-Wl,--skip-wit-component`.
- `examples/smoke-wasi-sdk-webgpu/eh_stubs.cpp` — 108-line abort-stub
  TU providing `__cxa_throw`, `__cxa_allocate_exception`,
  `__gxx_personality_v0`, `_Unwind_Resume`, `__wasm_lpad_context`, etc.
  Satisfies the exception-ABI symbols the `-fexceptions`-compiled
  WebGPU backend TUs emit, without pulling in `libc++abi` EH. Runtime
  `throw` aborts the process (equivalent to `std::terminate` on the
  noeh libc++ variant).
- `examples/smoke-wasi-sdk-webgpu/run-smoke-webgpu.sh` — end-to-end
  runner. Success gates:
  1. `wasm-ld` resolves cleanly against the whole-archive'd WebGPU
     backend + the shim.
  2. `wasm-tools print smoke.wasm | grep -c 'import "browser:webgpu'`
     ≥ 1.
  3. `wasm-tools component embed` + `wasm-tools component new` wraps
     the core module with the smoke world's component-type section.
  4. Compose vs. a browser:webgpu satisfier (auto-detect: wasm
     component → `wac plug` + `wasmtime run`; native host →
     `browser-webgpu-host` binary invokes `wasi:cli/run` directly).
  5. Runner prints `SMOKE OK: webgpu forward output = 12.00 42.00
     96.00 176.00` for the `(a+b)*a+b` fixture partitioned onto
     VulkanBackend (== WebGPU delegate id).
- `examples/smoke-wasi-sdk-webgpu/wit/world.wit` — smoke consumer
  world; `include wasi:cli/command@0.2.0` covers the wasi:*
  transitives, plus explicit `import browser:webgpu/{gpu,types}@0.8.0`
  mirroring the shim's producer-side world.

### 2.5 Docs

- `docs/native-embedder-design.md` §4 — the "WebGPU wiring plan"
  section. Notable stance: the wasi:nn / inference satisfiers
  **never import `browser:webgpu` directly** — they import the
  Layer-1 primitive `host:executorch-runtime@0.1.0`, which carries
  the `delegate` selector. The **native embedder** decides how
  `delegate::vulkan` gets fulfilled (native `wgpu` vs. eventually a
  wasm-side `executorch-runtime-component` that imports
  `browser:webgpu`).
- `crates/wasi-dawn-shim/README.md` — full coverage table, deviations
  from ORT-wasm's shim, and the WIT-extension follow-up list
  (compute-pass timestamp-write side, feature-name namespace widening).

---

## 3. Upstream ExecuTorch backend chosen

The peer wrapped **ExecuTorch's `backends/webgpu/` backend** — a
first-party Dawn-shaped C++ WebGPU backend that lives in the
`pytorch/executorch` tree. Notes:

- The backend's delegate ID at runtime is the string
  `"VulkanBackend"` (WebGPU registers under the Vulkan backend name;
  see `WebGPUBackend.cpp:192`). AOT partitioning is done via
  `VulkanPartitioner` + a WebGPU op allowlist
  (`backends/webgpu/test/tester.py:WEBGPU_SUPPORTED_OPS`).
- The backend links `vulkan_schema` for the VK00 FlatBuffer format
  the AOT partitioner emits. The peer's build turns
  `EXECUTORCH_BUILD_VULKAN=OFF` — the WebGPU CMake includes the
  vulkan subdir with `EXCLUDE_FROM_ALL` to reach `vulkan_schema`
  only.
- The backend hits Dawn's `<webgpu/webgpu.h>` for every GPU-side
  call. Native path resolves via a system Dawn install
  (`find_package(Dawn REQUIRED)`); Emscripten path uses
  `--use-port=emdawnwebgpu`; the wasi-sdk path (the peer's new
  addition) uses wasi-dawn-shim.

---

## 4. Build shape

What compiles, what links, what the emitted component looks like.

### 4.1 What compiles

Under `bash scripts/build-wasi-sdk-webgpu.sh`:

- `libexecutorch_core.a` (wasm), `libexecutorch.a`, the extension
  set (module_static + tensor + data_loader + flat_tensor +
  named_data_map + runner_util + evalue_util + kernels_util_all_deps
  + portable_kernels + portable_ops_lib) — all wasm-format wasi-sdk
  builds, from the widened wasi-portable ExecuTorch tree.
- `backends/webgpu/libwebgpu_backend.a` — wasm-format, compiled with
  the per-target `-fexceptions` override (patch 0011 hunk b).
- `wasi_dawn_shim/libwasi_dawn_shim.a` — the shim static lib, built
  as an `add_subdirectory` cousin.
- `vulkan_schema` — FlatBuffer schema only (no vulkan runtime).

Explicitly OFF: XNNPACK, pthreadpool, cpuinfo, tests, executor_runner.
`EXECUTORCH_BUILD_VULKAN=OFF` (vulkan_schema comes in through the
webgpu subdir's EXCLUDE_FROM_ALL trick).

### 4.2 What links

The smoke consumer (`examples/smoke-wasi-sdk-webgpu/`) is the link
shape a downstream cognition component would mirror:

```
smoke.wasm = wasm-ld [
  -Wl,--whole-archive
    libexecutorch.a                       # keeps backend registrar
    libportable_ops_lib.a                 # keeps ATen op registrar
    libwebgpu_backend.a                   # keeps VulkanBackend registrar
  -Wl,--no-whole-archive
    libportable_kernels.a
    libextension_module_static.a
    libextension_tensor.a
    libextension_data_loader.a
    libextension_flat_tensor.a
    libextension_named_data_map.a
    libextension_runner_util.a
    libextension_evalue_util.a
    libkernels_util_all_deps.a
    libexecutorch_core.a
    libwasi_dawn_shim.a                   # Dawn C ABI + WIT-import externs
    -lwasi-emulated-mman                  # for mmap/munmap/mprotect
  -Wl,--allow-undefined                   # WIT imports resolve at compose
  SHELL:-Wl,--skip-wit-component          # emit core module, not a component
] + eh_stubs.cpp                          # abort-stubs for __cxa_*, _Unwind_*
```

Three critical link tricks:

1. **Whole-archive** on the three registrar-carrying archives:
   `libexecutorch.a` (backend registrar), `libportable_ops_lib.a`
   (op registrar), `libwebgpu_backend.a` (`"VulkanBackend"`
   registrar). Registration is by string name; nothing in the
   runner's TU takes their address to trace, so wasm-ld's
   dead-strip would drop them without `--whole-archive`.
2. **`--allow-undefined`** because `libwasi_dawn_shim.a`'s WIT-import
   externs are `__attribute__((import_module("browser:webgpu/..."),
   import_name("...")))` — resolved at wasm-component-encode time,
   not at wasm-ld time.
3. **`--skip-wit-component`** so the shim's hand-authored externs
   don't fight `wasm-component-ld`'s auto-emitted component-type
   section. The two-step promotion happens outside wasm-ld:
   `wasm-tools component embed` + `wasm-tools component new` against
   the world in `wit/world.wit`.

### 4.3 What the emitted component looks like

- Core `smoke.wasm`: standard wasi:cli/command exports (`run`,
  `memory`, `cabi_realloc`), plus imports from
  `browser:webgpu/gpu@0.9.0` (36 canonical names) + the usual
  `wasi:{cli,io,filesystem,clocks,random}@0.2.0` set.
- After `wasm-tools component embed + new` against the smoke world:
  a wasip2 component with the same imports/exports declared in the
  component-type section.
- After `wac plug` compose against a browser:webgpu satisfier
  component: fully-linked component with only wasi:cli/command
  imports left. `wasmtime run --dir . -- smoke.wasm.composed` runs
  it.

---

## 5. Composition pattern (integration into cognition's adopt lane)

The peer's docs are explicit: **the wasi:nn and
`tegmentum:ai/inference` satisfiers do NOT import
`browser:webgpu` directly**. Two-layer discipline:

- **Layer-1** primitive `host:executorch-runtime@0.1.0` carries the
  `delegate: option<delegate>` selector on `session::load`.
- **Layer-2** wasi-nn / inference satisfiers translate wasi:nn's
  `execution-target::gpu` onto `delegate::gpu-auto` and hand the
  work down to Layer-1. Neither Layer-2 crate ever mentions
  `browser:webgpu`.

WebGPU enters at one of two seams below Layer-1:

- **Native embedder** (`crates/executorch-runtime-native/`) — the
  Rust crate that answers `host:executorch-runtime`. On a desktop
  host it maps `delegate::vulkan` → ExecuTorch Vulkan backend →
  system driver via native Dawn or system Vulkan. No shim in play.
- **Future `executorch-runtime-component`** (v0.2+, deferred) — a
  wasm-side component analogous to cognition's
  `tvm-runtime-component`, which imports `browser:webgpu@0.8.0`
  directly. This is exactly the crate that would consume the
  wasi-dawn-shim built ExecuTorch WebGPU backend (§4.2's `.a` set),
  composed against browser:webgpu at wac-plug time in cognition's
  adopt lane.

Cognition-side wiring already exists at the WIT level (peer
uncommitted work in `crates/wasi-nn-executorch-component/`,
`crates/inference-provider-executorch-tiered/`,
`crates/executorch-native-host/`, plus the sibling smoke crates —
peer scope, not touched here). The WebGPU-specific
`executorch-runtime-component` is the piece that remains unbuilt on
the ExecuTorch side.

Cognition already migrated its TVM WebGPU arm to
`browser:webgpu@0.8.0` (commits `bae177b`, `84e22ca`, `ee8275c`,
`bcfc25b`, `0d90c4d`) — the adopt-lane router, slot table, and
browser-side satisfiers all speak 0.8.0. An ExecuTorch (or LiteRT)
wasm-side runtime component that imports `browser:webgpu@0.8.0`
plugs in without a wave of adopt-side refactors.

---

## 6. Patches inventory (WebGPU-relevant)

| # | File | Fix | Applies to LiteRT? |
|---|------|-----|--------------------|
| 0001 | `runtime/core/portable_type/c10/torch/headeronly/macros/Macros.h` | Widen vendored PyTorch c10 `__assert_fail` guard to include `__wasi__`. | No — LiteRT does not vendor PyTorch c10. |
| 0002 | `CMakeLists.txt` | Widen wasm `executor_runner` gate to `EMSCRIPTEN OR WASI`; skip `extension/wasm` subdir under WASI. | Mirror-worthy pattern: any top-level CMakeLists that gates wasm blocks on Emscripten only will need widening for LiteRT's tree too. |
| 0003 | `extension/threadpool/threadpool.cpp` | Widen `pthread_atfork` guards to exclude wasi. | Yes if LiteRT vendors any pthreadpool-shaped code (it does — via XNNPACK); same pattern applies. Phase 5.1's XNNPACK work already touches this territory. |
| **0011** | `backends/webgpu/CMakeLists.txt` | **WebGPU CMake integration for wasi-sdk: swap native Dawn for the shim, per-target `-fexceptions`, extend install export set.** | **Yes at the pattern level.** LiteRT's WebGPU delegate CMakeLists will need the analogous three hunks: (a) swap native GPU-runtime integration for the LiteRT-equivalent shim, (b) reconcile any exception-vs-noeh split, (c) install-export housekeeping if applicable. |
| 0020 | `backends/xnnpack/third-party/pthreadpool/CMakeLists.txt` | Real pthreads path for `PTHREADPOOL_WASI_THREADS=ON`. | Yes for LiteRT's threaded lane (peer Phase 5.2), orthogonal to WebGPU. |
| 0021 | `extension/threadpool/threadpool.cpp` | `EXECUTORCH_NUM_THREADS` env-var num_threads override under wasi-p1-threads. | Yes for LiteRT's threaded lane, orthogonal to WebGPU. |

Only 0011 is WebGPU-specific. LiteRT will need its own analog of
0011 pointed at the LiteRT WebGPU delegate CMakeLists — the shape
(guard swap of native GPU integration for a shim `add_subdirectory`)
is a direct copy; the target and the shim symbol name are the
LiteRT-specific bits.

---

## 7. Design decisions extracted from peer docs

Non-obvious calls the peer made and the reasoning behind them
(sources: `README.md`, `docs/native-embedder-design.md`,
`crates/wasi-dawn-shim/README.md`, `patches/README.md` per-patch
justifications):

- **Layer-2 satisfiers stay variant-agnostic.** wasi-nn /
  `tegmentum:ai/inference` never import `browser:webgpu`; the
  delegate selector lives on Layer-1. This matches cognition's
  variant-agnostic satisfier discipline (per M16 §5.5.c) and lets
  the same wasi-nn wasm satisfy CPU, GPU-native, and GPU-browser
  hosts without re-emit.
- **Shim vs. wit-bindgen.** The wasi-dawn-shim hand-writes canonical-
  ABI externs rather than pulling in wit-bindgen — deliberate. It
  keeps the shim vendorable straight into the ExecuTorch WebGPU
  backend link line (no bindgen build dep, no generated-Rust-into-C
  interop mess). Every extern carries
  `__attribute__((import_module("browser:webgpu/gpu@0.9.0"),
  import_name("<canonical>")))` so `wasm-tools component new`
  resolves them at compose time.
- **Handle wrapping.** Dawn opaque `WGPUFoo` → `shim_handle*` heap
  wrapper carrying the WIT i32 own-handle. Uniform Release dtor,
  out-of-line kind-tag debug, mirrors webgpu-wit-shim's pattern.
- **Future synthesis.** Dawn's Future+Wait model synthesized on top
  of sync WIT calls (mint monotonic future IDs, fire callbacks
  inline, `wgpuInstanceWaitAny` reports every slot complete). Peer
  chose this over asking browser-wit to add async — a shim-side
  concern, not a WIT concern.
- **`-fexceptions` per-target vs. global.** Global wasi-sdk toolchain
  wrapper stays `-fno-exceptions` (matches ExecuTorch's discipline).
  Only `webgpu_backend` overrides to `-fexceptions` — 200+ throw
  sites make widen-source impractical. Consumer supplies
  `eh_stubs.cpp` to satisfy the exception-ABI symbols with aborts.
  A runtime throw becomes `std::abort()`, indistinguishable from
  `std::terminate()` on the noeh libc++ variant. Every catch block
  is unreachable but still compiles.
- **WIT extensions preferred over shim emulation.** Query sets +
  full 31-field `limits` + `adapter.get-features` all landed as
  additive v0.8 batches in browser-wit (commits `589b777`,
  `3d05984`) rather than being approximated in the shim. This is
  the exact "WIT extensions > emulation" posture from the user's
  stored memory.
- **Delegate ID is a string.** WebGPU registers as `"VulkanBackend"`
  in ExecuTorch's backend registry. Whole-archive links are
  required because the registrar TU takes no external reference.
  Same trick applies to op registrars.
- **Backend-ID string verification path is public.**
  `docs/native-embedder-design.md` §3.2 documents that
  `"VulkanBackend"`, `"MetalBackend"`, `"MPSBackend"` are best-guess
  until grep'd against ExecuTorch's `REGISTER_EXECUTORCH_BACKEND`
  macro. Failed lookups silently no-op — safe to ship ahead of
  confirmation.
- **`browser:webgpu@0.8.0` is the canonical target.** No consideration
  of 0.7 or a private fork. Cognition-wide alignment.

---

## 8. Transferable to LiteRT

Pattern-level lessons that carry over regardless of LiteRT ≠
ExecuTorch API differences:

- **Two-layer split with a `delegate` selector on Layer-1.** LiteRT
  should not add `browser:webgpu` to its wasi-nn / inference
  satisfier worlds. Push the GPU choice into the Layer-1 primitive's
  session-load parameters. LiteRT already has this shape from
  Phase 4.
- **Sidecar build script, not a flag on the main build.** A separate
  `scripts/build-wasi-sdk-webgpu.sh` reusing the same toolchain
  wrapper is cleaner than growing the CPU-arm build with a WebGPU
  toggle. Concrete benefit: XNNPACK stays OFF in the WebGPU lane,
  which sidesteps XNNPACK's wasi-sdk patches (0004-0010 in the peer
  tree) entirely. LiteRT can mirror this — a `scripts/build-wasm-
  webgpu.sh` sidecar to `scripts/build-wasm.sh` that skips XNNPACK.
- **Whole-archive links + abort-stubs.** Both apply as-is. GPU
  delegate registrars are string-lookup like backend registrars.
  Exception-ABI abort stubs are boilerplate — copy `eh_stubs.cpp`
  verbatim.
- **Late-resolved WIT imports.** `-Wl,--allow-undefined` +
  `--skip-wit-component` + `wasm-tools component embed/new` is the
  right posture for any shim that hand-writes `import_module`
  externs. LiteRT's shim (whatever surface it wraps) uses the same
  pattern.
- **WIT extensions > emulation.** If LiteRT's WebGPU delegate needs
  browser:webgpu surface that 0.8.0 doesn't cover, propose an
  additive v0.8 extension to browser-wit rather than approximate
  in the shim. The peer's `browser-wit @ 589b777` + `3d05984`
  batches are the working model.
- **Two-target world file.** The shim's world imports both
  `browser:webgpu/gpu@0.9.0` and `browser:webgpu/types@0.9.0`
  separately, so consumers that need the raw types (records +
  variants) apart from the gpu-method surface get them cleanly.
  Copy this shape.
- **Runtime component is the eventual home.** ExecuTorch defers
  `executorch-runtime-component` to v0.2+; the wasi-sdk-built
  WebGPU backend is the raw material for it. LiteRT will end up in
  the same shape — a wasm-side `litert-runtime-component` (the
  Phase 4.5 crate already exists) that imports `browser:webgpu`
  directly, composed against the browser satisfier by the adopt
  lane. The compose flow, wac-plug orchestration, and adopt-side
  slot table all already exist in cognition after the
  browser:webgpu@0.8.0 migration.

---

## 9. Not transferable

ExecuTorch-specific bits that have no LiteRT analog:

- **wasi-dawn-shim itself.** ExecuTorch's WebGPU backend is
  Dawn-shaped. LiteRT's native GPU delegate is not — it wraps
  OpenCL/Vulkan/Metal through TFLite's own dispatch abstraction
  (`tflite::gpu::*` in `tensorflow/lite/delegates/gpu/`). Copying
  the shim body wholesale won't compile. LiteRT will either:
  (a) need its own shim that mirrors the LiteRT GPU-delegate's C++
      surface onto browser:webgpu (larger surface, less mature);
  (b) rely on LiteRT's newer WebGPU delegate if one exists in
      Phase 5.4a's upstream probe (peer's territory — check that
      finding); or
  (c) forgo GPU delegate under wasm entirely for v1 and lean on
      the XNNPACK arm's Phase 5.1 win (56 ms median).
  The peer's shim architecture — hand-written canonical-ABI externs,
  handle wrapping, future synthesis — is copyable as a template. The
  Dawn header + `wgpu*()` implementations are ExecuTorch-specific.
- **VulkanPartitioner as the WebGPU AOT partitioner.** ExecuTorch
  reuses its Vulkan backend's partitioner + a WebGPU op allowlist
  for AOT partitioning; LiteRT's `.tflite` files carry no such
  partition marker. Whatever LiteRT chose for its WebGPU delegate
  AOT flow is completely different.
- **21-arm `executorch::Error`.** ExecuTorch's error taxonomy is
  its own; LiteRT's `TfLiteStatus` (or the v2 equivalent) is
  smaller. Mapping details don't transfer.
- **Patch 0011's specific hunks.** The pattern (widen guards, swap
  native GPU integration for shim `add_subdirectory`, per-target
  `-fexceptions`, install-export widen) is copyable; the file
  paths and hunk line numbers are ExecuTorch-tree-specific.

---

## 10. Verdict — is the pattern a clear template for LiteRT WebGPU?

**Yes, at the frame level. No, at the shim body.**

The peer has built a production-shape end-to-end WebGPU pathway
under wasi-sdk that the LiteRT integration can copy step-for-step
for:

1. Build scripts (`scripts/build-wasm-webgpu.sh` sidecar shape).
2. Patch discipline (numeric-ordered, single-purpose, widen-guard
   posture, WebGPU-specific patch analogous to 0011).
3. Link shape (whole-archive registrars, allow-undefined for WIT
   imports, skip-wit-component, per-target -fexceptions with abort-
   stub consumer).
4. Component compose (`wasm-tools embed/new` + `wac plug` against
   the browser:webgpu satisfier).
5. WIT posture (variant-agnostic Layer-2, delegate selector on
   Layer-1, world imports both `gpu` and `types`, extensions to
   browser-wit rather than shim-side emulation).
6. Integration into cognition's adopt lane (wasm-side runtime
   component analogous to `tvm-runtime-component` +
   `executorch-runtime-component`).

The one piece that requires original LiteRT-specific work is the
GPU-facing shim itself: what LiteRT's WebGPU delegate consumes at
the C++ level, and what `browser:webgpu@0.8.0` (or a v0.9
additive-extended version) has to provide to satisfy it. Phase 5.4a
(upstream LiteRT WebGPU delegate probe) is the peer that answers
half of that question; the other half is a scoping call on how
big the shim surface has to be for LiteRT's smaller ML op set.

Cognition-side wiring is already done: the `browser:webgpu@0.8.0`
migration on main (commits `bae177b` through `0d90c4d`) means the
adopt-lane router, slot table, JS satisfiers, and TVM WebGPU
consumer are all 0.8.0-native. A LiteRT WebGPU runtime component
that imports 0.8.0 slots in with no adopt-side refactor.
