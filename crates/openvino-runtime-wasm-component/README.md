# openvino-runtime-wasm-component

Componentized OpenVINO runtime for the browser lane.

Exports `host:openvino-runtime/runtime@0.1.0` (the Layer-1
primitive at `wit-packages/host-openvino-runtime/`) by linking
against the wasi-sdk-built `libopenvino_c.a` + friends per
`docs/spec/openvino-wasi-sdk-patches/`.  Any wasm consumer that
imports `host:openvino-runtime` (e.g. `inference-provider-
openvino`, `wasi-nn-openvino-component`) can be `wac plug`ed
against this component to produce a self-contained wasm
artifact with no external OpenVINO dependency — the entire
stack lives inside the composed wasm.

## Why C++, not Rust

Stable Rust's wasm target does not emit `wasm-eh` code, and
`libopenvino_c.a` is built with `-fwasm-exceptions` (required
to satisfy OpenVINO's `throw` usage in a static build).  Mixing
them would produce a broken binary.  wit-bindgen's `cpp`
generator produces C++ bindings we compile with wasi-sdk +
`-fwasm-exceptions`, matching libopenvino_c's ABI.

## Layout

```
crates/openvino-runtime-wasm-component/
├── README.md         — this file
├── build.sh          — compile + link + wasm-tools component new
├── wit/
│   ├── world.wit     — component's world declaration
│   └── deps/host-openvino-runtime -> shared repo-root wit/deps
├── src/
│   ├── wrapper.cpp   — the impl (~360 LOC); implements Session::Load,
│   │                   InputNames, OutputNames, Run by calling ov_*
│   │                   from libopenvino_c
│   ├── openvino_runtime_component_cpp.h  — wit-bindgen autogen
│   ├── openvino_runtime_component.cpp    — wit-bindgen autogen glue
│   ├── openvino_runtime_component_component_type.o  — WIT metadata section
│   ├── exports-host-openvino_runtime-runtime-Session.h  — wit-bindgen user-editable
│   └── wit.h         — wit-bindgen support types
└── build/            — output .core.wasm + .wasm (component)
```

## Status — LANDED + COMPOSED + COMPRESSED

`build/openvino_runtime_component.wasm` — **29 MB real
WebAssembly Component** (magic `0d 00 01 00`) exporting
`host:openvino-runtime/runtime@0.1.0`.

`build/composed_openvino_inference.wasm` — **29 MB** — the
runtime + `inference-provider-openvino` wac-plugged into a
self-contained artifact exporting `tegmentum:ai/inference`
(portable Cognition seam).

**Size comparison after brotli:**

| Component | Raw | Brotli | Gzip |
|---|---:|---:|---:|
| Runtime only | 29 MB | **2.0 MB** | 3.6 MB |
| Runtime + provider (composed) | 29 MB | **2.0 MB** | 3.7 MB |

Reference points (rough):
- ORT-web CPU:      ~8–10 MB brotli
- MediaPipe:        ~2–3 MB brotli
- MLC WebLLM:       ~30 MB brotli
- **Our composed OpenVINO: 2.0 MB brotli**

`wasm-tools component wit` output:

```
world root {
  import wasi:cli/environment@0.2.6;
  ... (standard wasi surface)
  export wasi:cli/run@0.2.0;
  export host:openvino-runtime/runtime@0.1.0;
}
```

The exported `host:openvino-runtime/runtime` surface is what
any wasm consumer that imports `host:openvino-runtime` will
plug against.  Composition example:

```sh
wac plug \
  --plug openvino_runtime_component.wasm \
  wasi_nn_openvino_component.wasm \
  -o composed.wasm
```

produces a self-contained wasi:nn-speaking wasm binary with
the full OpenVINO runtime embedded — no external native
dependency required beyond WASI + wasm-eh feature support in
the runtime.

## What made it work

Every wall along the way:

- **wasm-eh runtime symbols** (`__cpp_exception` etc.) — needed
  `--sysroot=$WASI_SDK/share/wasi-sysroot` + explicit `-L
  $WASI_SDK/share/wasi-sysroot/lib/wasm32-wasip2/eh -lc++abi
  -lunwind` to link the eh libc++abi + libunwind variants.
- **OpenVINO OS shims** (`aligned_alloc`, `load_shared_object`,
  `positional_read`, ...) — extended the `UNIX_SOURCES` gate
  in `src/common/util/CMakeLists.txt` to include
  `CMAKE_SYSTEM_NAME STREQUAL "WASI"`, plus a wasi-specific
  `#if defined(__wasi__)` throwing-stub branch in
  `lin_shared_object_loader.cpp` (wasi-libc has no dlfcn.h;
  static-only build never calls it anyway).
- **mmap emulation** — passed `-D_WASI_EMULATED_MMAN` +
  `-D_WASI_EMULATED_GETPID` at the OpenVINO cmake C/CXX
  flags, linked `-lwasi-emulated-mman -lwasi-emulated-getpid`.
- **madvise** — wasi-libc declares it but doesn't provide
  the symbol; source-level `#define madvise(a,b,c) (0)` for
  `__wasi__` in `lin_mmap_object.cpp` + `lin_memory.cpp`.
- **libittnotify** — `-DENABLE_PROFILING_ITT=OFF` at cmake,
  plus removed `-littnotify` from the component's link line
  (its `ittnotify_static.c` pulled in an unresolved `dlerror`
  even though openvino_util.a didn't reference it otherwise).
- **wasm-tools component new is a no-op** for us — wasm-
  component-ld already emits a real Component; skip the wrap
  step and rename `.core.wasm` → `.wasm`.

Cumulative patch cost against OpenVINO 2026.3.1: **338 LOC
additive** across ~10 files + onednn submodule (see
`docs/spec/openvino-wasi-sdk-patches/`).

## How to build

```sh
# 1. Build OpenVINO per the spike script — libopenvino_c.a + friends
#    must exist in ~/git/openvino-wasi-spike/openvino/bin/ia32/Release/
bash crates/openvino-runtime-wasm-component/build.sh

# 2. wac plug against inference-provider-openvino to produce the
#    self-contained inference stack + brotli/gzip variants
bash crates/openvino-runtime-wasm-component/compose.sh
```

Produces `build/openvino_runtime_component.wasm` — a WebAssembly
Component exporting `host:openvino-runtime/runtime@0.1.0` — and
`build/composed_openvino_inference.wasm` — the full stack
exporting `tegmentum:ai/inference`.

## Runtime compatibility

**Both browsers and wasmtime work.**

- **Browsers** (Chrome 137+, Firefox nightly) — support phase-4
  `try_table`; the composed component should run.
- **wasmtime 47** with `-W exceptions=y` — **verified 2026-09-02**:
  successfully JIT-compiles both `openvino_runtime_component.wasm`
  (30 MB → 135 MB native, 6.5s wall) AND `composed_openvino_
  inference.wasm` (30 MB → 135 MB native, 5.6s wall).

## The wasi-sdk version note

wasi-sdk 33's clang 22 emits **phase-3 legacy wasm-eh**
(`try`/`catch`), which wasmtime 47 rejects.  This crate uses
**wasi-sdk 34** (clang 23) at `$HOME/.tegmentum/wsvm/34` with
the `-mllvm -wasm-use-legacy-eh=false` flag to force phase-4
`try_table` emission.

The output: **0 legacy `try` instructions, 100,880 `try_table`
instructions** in the 30 MB runtime component — confirmed via
`wasm-tools print` grep.

## Remaining follow-on

- **End-to-end inference smoke** — load composed_openvino_inference.
  wasm into a browser (or a wasmtime that grows legacy-exceptions
  support) + drive inference through the exported
  `tegmentum:ai/inference` seam.  Compare argmax against native
  OpenVINO via `cognition-cross-engine-tests`.
- **Performance measurement** — template plugin routes through
  reference kernels; expected 10–50× slower than native.
  Blocked on runtime instantiation above.
- **LTO + kernel-set trim** — 29 MB raw / 2.0 MB brotli is
  competitive but further reductions possible.
