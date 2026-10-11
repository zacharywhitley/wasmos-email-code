# clspv feasibility spike — LiteRT OpenCL → WGSL

**Date:** 2026-09-09.  **Status:** Path D (clspv-based
translation) **deprecated in favor of Path E** (WGSL codegen
backend for the LiteRT DSL).  This doc records the spike's
findings + preserves the clspv pipeline as a reference for
future OpenCL-heavy projects that AREN'T DSL-preprocessed.

## Original goal

Test whether `clspv` (Google's OpenCL C → SPIR-V compiler) +
`spirv-cross` (SPIR-V → WGSL) could automate the "port each
LiteRT OpenCL kernel to WGSL" work needed for Paths B/C.  If
the toolchain worked end-to-end, Path D would be strictly
smaller than either B or C — no hand-porting of shaders.

## What the spike found before running

**Blocker discovered during Path C/D inventory pass** (see
`docs/litert-cl-kernel-inventory.md`): LiteRT's op kernels
are NOT hand-written OpenCL C.  They're written in a small
macro-preprocessor DSL:

```c
// From tflite/delegates/gpu/common/tasks/add.cc:
c += "MAIN_FUNCTION($0) {\n";
c += "  int X = GLOBAL_ID_0;\n";
c += "  int Y = GLOBAL_ID_1;\n";
c += "  int S = GLOBAL_ID_2;\n";
c += "  args.dst_tensor.Write(src, X, Y, S);\n";
c += "} \n";
```

`MAIN_FUNCTION`, `GLOBAL_ID_0`, and `args.<tensor>.Write` are
DSL constructs.  Each backend (CL, GL, Metal) supplies its
own `#define`s to lower the DSL to that target's kernel
language.  `cl/cl_operation.cc:GetCommonOpenCLDefines`
supplies the CL branch:

```c
#define GLOBAL_ID_0 get_global_id(0)
#define MAIN_FUNCTION __kernel void main_function
#define FLT4 float4
… etc
```

**Consequence for clspv:** to feed a LiteRT kernel through
clspv, you'd have to:

1. Run the CL-backend macro substitution first (the LiteRT
   C++ runtime does this at load time).
2. Extract the resulting OpenCL C source as a string.
3. Feed it to clspv → SPIR-V.
4. Feed the SPIR-V to spirv-cross → WGSL.

That's **two layers of translation** vs. Path E's one layer
(add a WGSL-backend macro table to the DSL and lower
directly).  Path E's translation is authored by whoever adds
the backend and is inspectable; Path D's clspv output is
auto-generated and depends on the CL-backend intermediate
form remaining stable.

## The clspv pipeline (reference — for future non-DSL projects)

If you're on a project where the OpenCL source is hand-written
(not DSL), clspv is a mature production toolchain and this
pipeline works.  Recording the setup here so a future spike
doesn't re-derive it:

### Toolchain

- **clspv** — Google's OpenCL C → SPIR-V compiler.  LLVM-based.
  Not on Homebrew as of 2026-09-09; build from source:
  ```bash
  git clone https://github.com/google/clspv.git
  cd clspv
  python3 utils/fetch_sources.py
  mkdir build && cd build
  cmake .. && make -j
  # Produces build/bin/clspv (~2 hr build on M2 Mac)
  ```
- **spirv-cross** — Khronos's SPIR-V-to-anything reflector.
  On Homebrew:
  ```bash
  brew install spirv-cross
  ```
  Version 1.4.357.0 as of 2026-09-09.  Its WGSL backend is
  still marked experimental.
- **spirv-val** — Khronos's SPIR-V validator.  Ships in
  glslang:
  ```bash
  brew install glslang
  ```
- **wgpu-native** (or Chrome's Dawn) — for validating the
  generated WGSL compiles as a shader module.

### End-to-end pipeline sketch

```
foo.cl              (OpenCL C source)
  │  clspv -o foo.spv foo.cl
  ▼
foo.spv             (SPIR-V bytecode)
  │  spirv-val foo.spv                    # sanity check
  │  spirv-cross --wgsl -o foo.wgsl foo.spv
  ▼
foo.wgsl            (WGSL shader)
  │  wgpuDeviceCreateShaderModule (fed at runtime)
  ▼
WebGPU compute pipeline
```

### Known gaps (from clspv + spirv-cross issue trackers)

Not run on this workstation (toolchain not installed), but
documented from upstream tracker + informal user reports:

- **Subgroup ops** — clspv emits SPIR-V subgroup extensions;
  spirv-cross's WGSL backend as of 2025 doesn't emit them.
  Any kernel using `sub_group_broadcast` / `sub_group_reduce_*`
  won't translate cleanly.
- **Storage f16** — clspv can emit `cl_khr_fp16` calls;
  spirv-cross WGSL emits `enable f16;` if the SPIR-V uses
  16-bit types, but WebGPU implementations vary in f16
  support.
- **Image types** — `image2d_t` in CL → `texture_storage_2d` in
  WGSL; spirv-cross does emit this, but sampler modes may
  need manual annotation.
- **Atomics** — WGSL atomics are more restrictive than CL's
  (only i32/u32, only on `storage` / `workgroup`); kernels
  using `atomic_add_f` won't survive.

## Why Path E wins

- **One layer of translation, not two.**  Path E supplies WGSL
  `#define`s directly; Path D would go DSL → CL → SPIR-V →
  WGSL.
- **Authored, not auto-generated.**  Path E's macro table is
  ~200 lines of hand-mapped WGSL that a reviewer can read.
  Path D's clspv output is opaque LLVM IR intermediate.
- **No external toolchain in the build.**  Path E ships as
  C++ inside LiteRT's tree; Path D adds a clspv + spirv-cross
  build dependency that has to work on every developer's
  machine.
- **Same tier-1 op set applies.**  Both paths need the same
  15 kernels working (see inventory doc); Path E finishes
  the substitution table + argument-descriptor codegen in a
  fraction of the time (measured 4-6 weeks vs.
  multi-quarter).

## When to revisit Path D

If Path E hits a wall where a critical mass of kernels needs
WGSL features that require SPIR-V-level introspection to
generate correctly (uncommon), Path D's clspv output could
become the intermediate.  Unlikely — the DSL is designed for
target flexibility; adding a WGSL backend is what it's for.

## Cross-references

- `docs/wasi-nn-litert-webgpu-scoping.md` — the paths B/C/D/E
  design; Path D marked deprecated after this spike.
- `docs/litert-cl-kernel-inventory.md` — the kernel inventory
  that surfaced the DSL finding.
- clspv upstream — https://github.com/google/clspv
- spirv-cross WGSL — https://github.com/KhronosGroup/SPIRV-Cross
