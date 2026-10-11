# OpenVINO wasi-sdk scalar-spike patch series

Patches applied to OpenVINO 2026.3.1 (tag `2026.3.1`,
commit `759c5a6ab8c066af5f4bc5ebd04643706012a37d`) during
the 2026-09-02 wasi-sdk build spike.  See
`../OPENVINO-UPSTREAM-SPIKE.md` §5 (2026-09-02 addendum) for
context.


## Coverage

Two patch files (openvino main repo + onednn submodule),
**~107 LOC additive total across 10 files**, carries the build
to **~99%** and produces:

- **`libopenvino.a`** (81 MB) — the main static library, wasm32-wasip2
- **`libopenvino_c.a`** (567 KB) — the C API library, containing
  every `ov_*` symbol `cognition-openvino-adapter-host` calls
  into (verified via `llvm-nm --defined-only`)
- 17 additional static archives (`libopenvino_reference.a`,
  `libopenvino_template_plugin.a`, `libopenvino_ir_frontend.a`,
  `libopenvino_interpreter_backend.a`, `libopenvino_onednn_cpu.a`,
  `libopenvino_runtime_s.a`, `libopenvino_offline_transformations.a`,
  `libopenvino_common_translators.a`, `libopenvino_xml_util.a`,
  `libopenvino_util.a`, `libopenvino_shape_inference.a`,
  `libopenvino_template_plugin_version.a`,
  `libopenvino_shutdown.a`, `libopenvino_itt.a`,
  `libopenvino_docs_snippets.a`, `libpugixml.a`, `libittnotify.a`)

**The core deliverables are on disk.** The only remaining
failures at 99% are demo/test targets
(`openvino_template_extension`) trying to link into
**shared** libraries — wasm-eh doesn't support shared libs,
and these targets aren't needed for downstream componentization.

Progress trajectory (each patch iteration = ~2-3 new files
guarded, ~10-15% more of the build tree cleared):

- 3 patches → 11% (xbyak wall reached; visibility.hpp fix is
  the load-bearing bit).
- +1 patch → 24% (thread_affinity.cpp).
- +3 patches → 45% (memory_debug.cpp mman guard,
  inference/CMakeLists.txt wasi exclusion of os/lin,
  attribute_adapter's size_t spec extended to __wasi__).
- +1 patch → 58% (system_conf.cpp joins the emscripten stub
  branch; memory_debug.cpp mprotect stub extended from
  win32-only to also cover wasi).
- +2 patches → 69% (utils.cpp: wasi stubs for
  check_for_symlinks + getpagesize; scatter_elements_update
  FE_DOWNWARD stub).
- +switch → 85% (disable ENABLE_INTEL_CPU, keep
  ENABLE_TEMPLATE=ON — the template plugin uses
  OpenVINO's reference implementations as its execution
  backend, sidestepping oneDNN's x86-JIT-only kernels;
  os_flags.cmake wasi linker-flag guard).

Static libraries produced at 85%:

```
libopenvino_util.a
libopenvino_shape_inference.a
libopenvino_reference.a       ← scalar kernels, the load-bearing bit
libopenvino_onednn_cpu.a
libopenvino_shutdown.a
libopenvino_common_translators.a
libopenvino_itt.a
libpugixml.a
libittnotify.a
libopenvino_docs_snippets.a
```

## Resolved: C++ exception ABI + shared-lib requirement

Previous revision documented an `__cxa_*` block at the final
DSO link.  The 2026-09-02 continuation resolved it via two
cmake-flag flips added to the spike script:

- **`-fwasm-exceptions`** on C_FLAGS + CXX_FLAGS +
  {EXE,SHARED,MODULE}_LINKER_FLAGS.  Selects wasi-sdk's `eh`
  libc++ variant (at
  `wasi-sysroot/include/wasm32-wasip2/eh/c++/v1/`) which uses
  the wasm-exception-handling proposal instead of the
  Itanium `__cxa_*` ABI.  Requires wasm-eh feature support at
  runtime (Chrome 137+, Firefox nightly, wasmtime with
  `--wasm-features exceptions`).
- **`-DBUILD_SHARED_LIBS=OFF`**.  wasi-sdk's `eh` sysroot
  ships **only** `.a` archives, not `.so` (contrast noeh which
  has both).  wasm-eh and shared-libs are mutually
  incompatible in wasi-sdk 33.  The static build succeeds; the
  produced `.a` files are what any downstream componentization
  layer would consume anyway.

One additional patch surfaced during the wasm-eh build:

- `src/core/xml_util/src/xml_deserialize_util.cpp` — extend
  the `__APPLE__ || __EMSCRIPTEN__` gate to include `__wasi__`.
  On 32-bit platforms `vector<size_t>` and `vector<long long>`
  are distinct types (same width on x86_64); the apple/
  emscripten path uses the cast-in-place idiom that avoids the
  conversion.

## Remaining follow-on work

Now that `libopenvino_c.a` + `libopenvino.a` build, the arc
past this spike is:

- **Componentization.** Link `libopenvino_c.a` (with all its
  transitive `.a` deps) into a WebAssembly Component that
  exports `host:openvino-runtime@0.1.0` (the Layer-1 WIT
  landed in cognition earlier this session at
  `wit-packages/host-openvino-runtime/`).  The `cognition-
  openvino-adapter-host` crate already implements this
  interface natively via `ov_*` C API calls; the same
  wit-bindgen `Host`/`HostSession` impl code should port
  directly to a `#[cfg(target_family = "wasm")]` guest that
  links against `libopenvino_c.a` and exports the WIT.
- **Test.** Load a small ONNX (e.g. inflect-nano encoder,
  3.6 MB, already in-tree at
  `web/public/models/inflect-nano/encoder.onnx`) through the
  produced wasm component + verify structural output parity
  against native OpenVINO via the existing
  `cognition-cross-engine-tests` harness.
- **Performance measurement.** Template plugin routes through
  reference kernels — expected 10–50× slower than native.
  Real risk: too slow to compete with ORT-web or
  WebNN-bridged OpenVINO for the same workload.  Measure
  before shipping.
- **Skip / disable the demo extension target.**
  `openvino_template_extension` fails at 99% because it tries
  to link into a shared library.  Not needed for the runtime;
  add `-DENABLE_TEMPLATE_EXTENSION=OFF` (or equivalent) to
  clean the build's exit status.

**Patch 0001** — main openvino repo (9 files, ~84 LOC):

- `src/common/util/src/file_util.cpp` — wasi stub for
  `get_ov_lib_path`.
- `src/core/include/openvino/core/visibility.hpp` — dedicated
  wasm arch flag; guards the x86 branch's `__ILP32__`
  predicate against `__wasm` so `OPENVINO_ARCH_X86` no longer
  falsely gates xbyak in for wasm targets.  Load-bearing.
- `src/inference/src/dev/threading/thread_affinity.cpp` —
  extends the existing macOS/Emscripten/Windows exclusion list
  to include `__wasi__`.
- `src/inference/CMakeLists.txt` — extends `NOT EMSCRIPTEN`
  gate on `os/lin/*.cpp` to also exclude WASI targets.
- `src/inference/src/system_conf.cpp` — joins `__wasi__` to
  the `__EMSCRIPTEN__` stub branch (no cpu topology / affinity
  concept on wasi).
- `src/core/include/openvino/core/attribute_adapter.hpp` +
  `src/core/src/attribute_adapter.cpp` — extends the size_t
  specialization gate to include `__wasi__` (on wasi-sdk
  wasm32-wasip2, `size_t` == `unsigned long` distinct type,
  needing its own AttributeAdapter spec).
- `src/core/reference/include/openvino/reference/scatter_elements_update.hpp` —
  stub `FE_DOWNWARD` when wasi-libc doesn't provide it (wasi-p2
  has no configurable rounding modes).
- `cmake/developer_package/compile_flags/os_flags.cmake` —
  wasm-component-ld doesn't accept `--exclude-libs`; new WASI
  branch elides those linker flags.

**Patch 0002** — onednn submodule (`src/plugins/intel_cpu/
thirdparty/onednn`, sha `f82d833d`, 2 files, ~22 LOC):

- `src/common/memory_debug.cpp` — (a) excludes wasi from the
  unix ifdef that pulls in `<sys/mman.h>`, (b) extends the
  win32 mprotect-stub gate to also cover wasi.  Debug
  scratchpad protection is a no-op on wasi.
- `src/common/utils.cpp` — wasi branches for
  `check_for_symlinks` (returns success/false; wasm preopen
  model already restricts symlink escape) and `getpagesize`
  (returns 4096; wasm32 uses 64 KiB linear-memory pages, this
  is only for oneDNN's memory-debug consumers which are no-op
  on wasi anyway).

## Non-obvious cmake flag: disable INTEL_CPU, enable TEMPLATE

The spike originally targeted `-DENABLE_INTEL_CPU=ON`.  The
intel_cpu plugin's oneDNN kernels are x86-JIT-only via
`intel_cpu/thirdparty/onednn/third_party/xbyak/xbyak.h` — a
separate xbyak copy from the openvino main repo's one, gated
by the compile flag `DNNL_TARGET_ARCH=x86_64`.  There's no
scalar fallback inside intel_cpu; it IS the AVX-JIT emitter
path.

`ENABLE_INTEL_CPU=OFF -DENABLE_TEMPLATE=ON` swaps in the
`template` plugin whose README states:

  > As a backend for actual computations OpenVINO reference
  > implementations is used, so the Template plugin is
  > fully functional.

The reference implementations are exactly what the
OV_CORE_USE_XBYAK_JIT gate in
`src/core/reference/include/openvino/reference/convert.hpp`
already provides scalar C++ fallbacks for once wasm arch is
correctly detected (patched by 0001).

## Upstreamability

All three patches are additive, non-behavior-changing on
existing platforms.  The visibility.hpp fix is arguably a
straight bugfix (wasm32 was miscategorised as x86 because it
defines `__ILP32__`).  Filing upstream is recommended once the
full spike lands — it reduces the ongoing patch surface for
anyone else attempting the wasi-sdk build.

## Not covered (next-round blockers)

See "Next-round blockers" in the Coverage section above.
Each iteration extends the coverage by another ~2-3 files and
another ~10-15% of build progress; the shape is stable and
patches are all short.  Realistic estimate: ~10-15 more files
to guard before the build completes, based on the observed
rate.

## Applying (updated for two-patch series)

```sh
git clone --depth=1 --branch=2026.3.1 https://github.com/openvinotoolkit/openvino.git
cd openvino
git submodule update --init --recursive --depth=1
patch -p1 < path/to/0001-openvino-wasi-sdk-scalar-spike.patch
(cd src/plugins/intel_cpu/thirdparty/onednn && \
    patch -p1 < path/to/../../0002-onednn-wasi-sdk-guards.patch)
```
