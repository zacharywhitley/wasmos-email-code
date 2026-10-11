# Native ExecuTorch embedder — design

Rust crate that implements the ADR-0004 Layer-1 primitive
`host:executorch-runtime@0.1.0` (defined in
`wit/deps/host-executorch-runtime/executorch-runtime.wit`) by linking
against the ExecuTorch C++ runtime. Third sibling to cognition's
`inflect-ort-kernel` (ORT / ONNX Runtime) and `inflect-tvm-kernel` (TVM
Relax VM).

Scaffold lives at `crates/executorch-runtime-native/`. Intended final
home is [cognition](https://github.com/tegmentum/cognition) — see §6.

**Cross-provider context.** How the ExecuTorch native-rust bench
numbers slot into the broader same-hardware picture (ExecuTorch
native-rust MobileNetV2 vs ORT adopt MobileNetV2 vs TVM adopt VITS)
is written up in
[`cross-provider-shootout.md`](cross-provider-shootout.md) — §2
covers why native-rust numbers are NOT directly comparable to the
wasm+JSPI adopt lanes, §3 does the same-model comparison with
the mandatory stack-axis caveat, and §5.1 flags the pending
`crates/executorch-native-host/` follow-up (peer PR #301) as the
gate for the clean same-model 2-way (ORT-adopt vs
ExecuTorch-adopt).

## 1. Decision — approach **A**

**Use the `executorch` crate (v0.12.0)** as a thin wrapping layer over
the ExecuTorch C++ runtime. Fallback: **B** (custom `cxx` bindings) if
the crate proves too coarse for delegate selection or falls behind
ExecuTorch head.

### The three choices

| | A. `executorch` crate | B. Custom `cxx` bindings | C. `libloading` + raw FFI |
|-|-|-|-|
| Effort now | ~1 day (scaffolded) | 2–4 weeks | 2–4 weeks (worse than B — see below) |
| Effort per ExecuTorch release | 0 (upstream keeps pace) | Days | Days |
| Delegate coverage | Documented as "backend options"; some backend-ID strings need verification (§3.2) | Full — you write the mapping | Full but manual |
| Build story for consumers | `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` + prebuilt static libs (well-documented by the sys crate) | Same as A + the caller compiles our shim too | ExecuTorch shared library on `LD_LIBRARY_PATH` / `DYLD_LIBRARY_PATH` |
| Bindings quality | cxx + bindgen, safe wrapping already done | We write the safe surface | Nothing safe — everything is `unsafe extern "C"` |
| Coupling risk | We depend on a single-maintainer crate (Barak Ugav) that ships to crates.io — active but small | None (we own it) | None |
| Cognition consistency | Matches how `inflect-ort-kernel` uses `ort` (single-crate wrapper) | Matches nothing — introduces a new pattern | Matches `inflect-tvm-kernel`'s libloading path |

### Why A wins the tradeoff

The [`executorch`](https://crates.io/crates/executorch) crate is
Apache-2.0, actively maintained (v0.12.0 published 2026-08-10,
matching ExecuTorch C++ 1.4.0), and covers everything on our v0.1
critical path:

- `Module::new(path)` + `Module::load(verification, backend_options)` — the load surface.
- `Module::method_names()`, `Module::method_meta(name)` — the introspection surface.
- `Module::execute(method, &[EValue])` and `Module::forward(&[EValue])` — the execute surface.
- `LoadBackendOptionsMap` + `BackendOption::new_{bool,int,str}` — the delegate-configuration surface.
- `tensor_ptr!` / `TensorPtr::from_array(ndarray::Array)` / `EValue::new(tensor)` — the tensor-in path.
- `EValue::as_tensor().into_typed::<T>().as_slice()` — the tensor-out path.
- `executorch::error::Error` — 21-variant enum we fold into the 5-arm WIT `runtime-error`.

The **fallback to B** matters mainly for one scenario: if we want
custom partitioner selection that the `executorch` crate hasn't wired
yet (e.g., forcing an XNNPACK partition on a `.pte` that was exported
without one). The v0.1 WIT `delegate` selector is documented as a
HINT — the .pte's compile-time partitioning is authoritative — so this
concern doesn't bite until we grow the interface. If it does, we can
add a small `cxx` shim next to `executorch` to expose the specific
missing call rather than rewrite from scratch.

**C loses** because ExecuTorch is a C++ library, not a plain C one.
`libloading` gives us `dlsym`, but the API surface is mangled C++ that
needs `cxx` (or bindgen with a hand-written `extern "C"` wrapper) to
call safely. TVM works with libloading because its runtime is C — this
does not translate to ExecuTorch. Doing C on ExecuTorch means writing
a `extern "C"` wrapper ourselves (approach B in disguise, with the
extra overhead of loading it dynamically).

### Research supporting the pick

| Signal | Value |
|--------|-------|
| `executorch` crate latest | 0.12.0 (2026-08-10) |
| First release | 0.1.0 (2024-08-03) |
| Total versions | 20 |
| Total downloads | 11,669 |
| Recent 90-day downloads | 1,973 |
| License | Apache-2.0 |
| Maintainer | Barak Ugav (single) |
| `executorch-sys` (transitive) | 0.12.0, `links = "executorch"` |
| Wraps ExecuTorch C++ | 1.4.0 |
| First-party PyTorch Rust bindings? | No — no `extension/rust/` in `pytorch/executorch`; C++, Swift, Kotlin only |
| Repo | https://github.com/barakugav/executorch-rs |
| C API? | ExecuTorch exposes a Module/Method C++ API; the sys crate wraps it via cxx (`links = "executorch"` in its manifest). |

Cross-check: `pytorch/executorch` ships bindings for C++, Swift, and
Kotlin. No first-party Rust surface exists. The barakugav crate is
the only mature Rust option today and its release cadence tracks
ExecuTorch C++ within weeks.

## 2. What builds today, what's stubbed

### Verified working (locally reproduced against `executorch` 0.12)

Ran on `2026-08-10` in this repo — commands, outcomes:

- `cargo check -p executorch-runtime-native --target wasm32-wasip1` → empty crate, no deps pulled. ✓
- `EXECUTORCH_RS_LINK=0 cargo check -p executorch-runtime-native` → real compile of the wasmtime bindgen + `executorch` + `executorch-sys` (no C++ link). ✓
- `EXECUTORCH_RS_LINK=0 cargo test -p executorch-runtime-native` → **13 unit tests pass** as of 2026-08-12 (7 original: name-synthesis, index-resolution, WIT variant walk; 6 new: f16 bit-cast reference-value read/write, curated-pattern roundtrip, 2^16-pattern roundtrip, empty-vec edge case, and a Float16 WIT-arm smoke — see §2.5). Tests link the test binary against the (link-disabled) ExecuTorch sys crate but never call into it, so they run without an ExecuTorch install. ✓
- `EXECUTORCH_RS_LINK=0 cargo check --workspace` → all three workspace members compile clean. ✓
- `cargo check --workspace --target wasm32-wasip1` → wasm-targeted workspace pass unaffected. ✓

### Builds today

- `Cargo.toml` — deps gated by `[target.'cfg(not(target_family = "wasm"))'.dependencies]` so `cargo build --target wasm32-wasip1 --workspace` from the justfile still succeeds. Features on the `executorch` dep: `std`, `module`, `ndarray`, `tensor-ptr` (the last is not implied by `module`, verified against the 0.12 feature map).
- `build.rs` — thin, only emits `rerun-if-env-changed` for `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` / `_C10_HEADERS_DIR` / `_LINK`.
- `src/lib.rs` — full body inside `#[cfg(not(target_family = "wasm"))]`, everything compiles:
  - `bindgen!` for `host:executorch-runtime/runtime@0.1.0`, pointed at `../../wit/deps/host-executorch-runtime` (this repo's `wit/` has no top-level package; consumers upstreaming to cognition adjust to `../../wit`).
  - `ExecutorchSession` carrier owning a `Module<'static>` + `NamedTempFile`.
  - `runtime::Host` + `runtime::HostSession` impls on `ResourceTable`.
  - `session::load` real body — spool bytes to a `NamedTempFile`, `Module::new(path).load(Some(InternalConsistency), backend_opts.as_ref())` with a `LoadBackendOptionsMap<'static>` derived from the WIT `delegate` enum.
  - `session::method_names` real body — `Module::method_names()`, sorted for determinism.
  - `session::input_names` / `session::output_names` real bodies — synthesize `input_N` / `output` / `output_N` because MethodMeta doesn't preserve real names (see §4).
  - `session::run` real body — validate names, build a `Vec<TypedTensorPtr>` (5-arm enum: F32/I32/I64/U8/I8) + a `Vec<EValue<'_>>` borrowing from those, call `Module::execute(method, &evalues)`, map outputs back to `NamedTensor` inside a nested scope so the module borrow releases before we put the module back in the resource table.
  - `add_executorch_runtime_to_linker` public fn.
  - 7 unit tests for name synthesis / index resolution / runtime-error variants (no ExecuTorch link required).

### Stubbed / risk-flagged

- ~~**`float16` inputs** return `Unsupported`. Requires the `half` feature on `executorch` and a `u16 → half::f16` bit-cast; not v0.1 scope.~~ **Landed 2026-08-12** — `Cargo.toml` now depends on `half = "2"` and enables `executorch/half` (which re-exports `half::f16` as `executorch::scalar::f16`, keying `ScalarType::Half`). `TypedTensorPtr` grew a `Float16(TensorPtr<'static, View<f16>>)` arm; `wit_to_tensor_ptr` reads `TensorData::Float16(Vec<u16>)`, bit-casts each u16 into `half::f16` via `f16::from_bits`, and hands the resulting `ndarray::Array<f16, _>` to `TensorPtr::from_array`. `evalue_to_wit` dispatches `ScalarType::Half` to a symmetric path — `into_typed::<f16>` → `as_data_ptr` slice → `f16::to_bits` → `TensorData::Float16(Vec<u16>)`. The bit-cast is isolated in two `pub` helpers (`f16_bits_from_wit` / `f16_bits_to_wit`) so the pure Rust conversion is unit-testable without linking ExecuTorch (6 new tests including a full 2^16-pattern roundtrip; keeps the crate at "tests never call C++" discipline). See §2.5.
- **Backend ID strings for Metal / MPS / Vulkan** are best-guess conventions (`"MetalBackend"`, `"MPSBackend"`, `"VulkanBackend"`). Confirmed strings: `"XnnpackBackend"`, `"CoreMLBackend"` (documented in executorch-rs README). Wrong strings silently no-op the map entry — safe to ship ahead of a real .pte with those delegates. Verification path in §3.2.
- **Non-tensor EValue outputs** (Int / Bool / Double / String from a training-loop export) surface as an unsupported scalar-type error via `EValue::as_tensor` panicking-on-non-tensor. Convert to a `Tag`-checked path in v0.2. Not blocking v0.1 which only exercises `forward()`-style exports.
- **`Module<'static>`** — because `Module::new(path)` doesn't borrow from any external buffer we can pin the lifetime to `'static`. If we migrate to `BufferDataLoader` (v0.2) the Module borrows from the buffer and we get a real `'a` — session carrier grows a self-referential shape. Deferred.
- **`ExecutorchSession: !Send`** by transitive property of `Module` / `TensorPtr` — mostly a wasmtime resource-table concern (which is `!Send`-safe under `wasmtime::Store`). If a consumer wants to move sessions between threads, they'll hit this; add a note in the crate README when someone asks.
- **Smoke test** with a real .pte program: not landed. Requires an ExecuTorch install + a trivial `.pte` fixture (e.g., the identity function). §7 has the plan.

### Blockers to end-to-end operation

1. **User must build ExecuTorch C++** and set `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` per the executorch-sys README. Nontrivial (CMake, per-backend toggles). Documented; ExecuTorch's per-backend build config is what forces the crate's `[features]` split.
2. **cxx-based crates need clang** at build time for bindgen. Standard on macOS; on Linux the user installs `libclang-dev`.
3. **First real .pte** — we haven't yet run a program through this pipeline. The design is derived from documentation + a hosted-doc walk of `executorch` 0.12; a semantic bug in `execute` output extraction (e.g., data-pointer aliasing to freed C++ storage) is possible until the first execute lands. §5 has the "fix locally" recipe.
4. ~~**`half::f16` and `bfloat16`** are pending; a caller sending a fp16 tensor gets `Unsupported`.~~ **`half::f16` landed 2026-08-12** (see §2.5 below). **`bfloat16` remains out of scope** — the joint WIT `tensor-data` variant in `wit/inference.wit` has a `float16(list<u16>)` arm but **no `bfloat16` arm** (verified 2026-08-12). Adding bf16 to this crate would require first extending the shared WIT contract (`tensor-data` + `element-type` enum) which is a cross-primitive change ORT / TVM sibling crates also see; deferred as its own future landing. Once the WIT arm exists, wiring is trivial — `executorch::scalar::bf16` (== `half::bf16` with the `half` feature already enabled) implements `Scalar` with `ScalarType::BFloat16`, so the change would mirror the f16 arms exactly.

### 2.5 float16 support (2026-08-12)

The Layer-1 WIT `tensor-data` variant (`wit/inference.wit`) has always
carried a `float16(list<u16>)` arm — the shared contract with the ORT
and TVM sibling primitives. Until 2026-08-12 the executorch-runtime-native
implementation returned `runtime-error::unsupported` on any `Float16`
input, because the crate hadn't yet enabled the `half` feature on
`executorch` (which controls whether `executorch::scalar::f16` is a
fully-arithmetic `half::f16` or a bit-transparent `u16` wrapper).

**What landed:**

- `Cargo.toml` — added `half = "2"` as a direct dep and appended
  `"half"` to the `executorch` feature list. `half` re-exports
  `half::f16` as `executorch::scalar::f16`, which already carries the
  unconditional `impl Scalar for scalar::f16 { const TYPE = ScalarType::Half }`
  in the executorch crate.
- `src/lib.rs::TypedTensorPtr` — grew a `Float16(TensorPtr<'static,
  View<f16>>)` arm alongside the existing five (F32, I32, I64, U8, I8).
- `src/lib.rs::wit_to_tensor_ptr` — the `TensorData::Float16(Vec<u16>)`
  match arm is now live. Each u16 is bit-cast to `half::f16` via
  `f16::from_bits` (which is a pure `#[repr(transparent)]` relabeling,
  not a numeric conversion), collected into a `Vec<f16>`, wrapped in
  an `ndarray::Array<f16, IxDyn>` via `ndarray::Array::from_shape_vec`,
  and handed to `TensorPtr::from_array` — same shape as the existing
  arms, just with a different element type.
- `src/lib.rs::evalue_to_wit` — the `ScalarType::Half` case is now
  live. `into_typed::<f16>` narrows the erased output tensor,
  `as_data_ptr` yields a `*const f16` over `numel` elements which we
  copy into a `Vec<f16>`, then `f16::to_bits` per element rebuilds
  the `Vec<u16>` for `TensorData::Float16`. Same "copy out before the
  EValue drop" discipline as the existing arms.
- `src/lib.rs::{f16_bits_from_wit, f16_bits_to_wit}` — two `pub`
  helpers isolate the bit-cast so it can be unit-tested without
  linking ExecuTorch. `TensorPtr::from_array` reaches into C++ and
  can't be exercised under `EXECUTORCH_RS_LINK=0`; the bit-cast half
  can, and this is where a wire-corruption regression would show.
- 6 new tests (13 total, all passing under `EXECUTORCH_RS_LINK=0`):
  reference-value read and write; roundtrip over a curated set of
  interesting patterns (±0, ±Inf, qNaN, subnormals); full 2^16-pattern
  roundtrip (cheap belt-and-braces guard against a future half-crate
  bump); empty-vec edge case (for 0-D scalar tensors); WIT type-level
  smoke on the `Float16` arm.

**What didn't:** bf16 — see Blocker #4 above. The WIT contract
doesn't carry a `bfloat16` arm today; extending it is a shared-contract
change touching the ORT and TVM primitives too.

## 3. Delegate selection — how it maps to ExecuTorch's real API

### 3.1 The picture in one paragraph

ExecuTorch delegates are baked into a `.pte` at **export time** by the
PyTorch partitioner (`XnnpackPartitioner`, `CoreMLPartitioner`, etc.).
At **load time** the C++ runtime discovers which delegates a `.pte`
needs and looks each of them up in a `BackendRegistry` populated by
whichever backend static libraries were linked in. The WIT
`delegate` selector on `session::load` is therefore a **hint** — the
partitioning has already spoken, and the runtime either finds the
requested backend (uses it), finds an alternative (falls back), or
raises an error (surfaced as `execution-failed` or `unsupported`).

### 3.2 Per-arm mapping

| WIT arm | ExecuTorch backend | Backend ID (verified?) | Notes |
|---------|--------------------|------------------------|-------|
| `xnnpack` | XNNPACK | `"XnnpackBackend"` (✓ verified 2026-08-11 in ExecuTorch 1.4.0 source at `backends/xnnpack/runtime/XNNPACKBackend.h::xnnpack_backend_key`) | Default CPU delegate; near-universal in exported .pte files. |
| `coreml` | CoreML | `"CoreMLBackend"` (✓ verified 2026-08-11 in ExecuTorch 1.4.0 source at `backends/apple/coreml/runtime/include/coreml_backend/coreml_backend_options.h::backend_id()` and `backends/apple/coreml/runtime/delegate/backend_delegate.h::name()`) | macOS / iOS. Uses Apple Neural Engine + GPU. |
| `metal` | ExecuTorch Metal | `"MetalBackend"` (✓ verified 2026-08-11 in ExecuTorch 1.4.0 source at `backends/apple/metal/runtime/metal_backend.cpp:696`) | Distinct from `mps`; new ExecuTorch native Metal backend. |
| `mps` | PyTorch MPS | `"MPSBackend"` (✓ verified 2026-08-11 in ExecuTorch 1.4.0 source at `backends/apple/mps/runtime/MPSBackend.mm:143`) | The older PyTorch MPS graph interpreter. **DEPRECATED in ExecuTorch 1.4** — the `executorch.backends.apple.mps` Python module emits `FutureWarning: MPS backend is deprecated and will be removed in ExecuTorch 1.4. Use the CoreML backend for iOS/macOS GPU acceleration`. The v0.2 export attempt via `MPSPartitioner()` failed with `TypeError: __init__() missing 1 required positional argument: 'compile_specs'` — API incompatibility on the shipped 1.4.0. Keep the WIT arm for backward compatibility but do NOT recommend it. |
| `vulkan` | Vulkan | `"VulkanBackend"` (✓ verified 2026-08-11 in ExecuTorch 1.4.0 source at `backends/vulkan/runtime/VulkanBackend.cpp:874`) | Cross-platform GPU. The WebGPU touchpoint (§4). |
| `gpu-auto` | any GPU delegate | (no options map) | Let the .pte's own partitioning decide. |
| `cpu` | force CPU | (no options map) | If .pte requires a GPU delegate that can't fall back to portable kernels, `execute` will fail. |

**v0.2 bench validation (2026-08-11):** Both `xnnpack` and `coreml` paths validated end-to-end on macOS/arm64 via `crates/executorch-bench-native` against `mobilenet_v2.pte` (xnnpack-partitioned) and `mobilenet_v2_coreml.pte` (CoreML-partitioned). Same argmax=904 on the deterministic ramp input from both backends; warm median 4.4 ms (xnnpack) vs 0.9 ms (CoreML) — 4.9x speedup for MobileNetV2 on Apple Silicon. See `crates/executorch-bench-native/build.rs` for the static-lib link discipline that force-loads the backend registration constructors (XNNPACK: `libxnnpack_backend.a` + deps; CoreML: `libcoremldelegate.a` + macOS `CoreML`/`Foundation`/`Accelerate` frameworks + system `libsqlite3.dylib`).

**Verification path for the ✗ strings:** grep `pytorch/executorch`
sources for `REGISTER_EXECUTORCH_BACKEND` (the C++ macro that names a
backend at registration time):

```
git clone https://github.com/pytorch/executorch
cd executorch
grep -rn "REGISTER_EXECUTORCH_BACKEND" backends/
```

The macro's first argument is the backend ID string. Fix `src/lib.rs::build_backend_options` per the actual strings.

### 3.3 What we DON'T control from `LoadBackendOptionsMap`

- **Whether a backend runs at all.** That's the .pte's partitioning.
- **Which subgraphs the backend claims.** Also baked at export time.
- **Runtime-side switching between two delegates on the same subgraph.** Not a thing in ExecuTorch's Method API today.

What we DO control:

- Per-backend **load-time options** — `num_threads` on XNNPACK, precision hints on CoreML, etc. Not exercised in v0.1 (we pass an empty options array), but the mechanism is wired.

## 4. WebGPU wiring plan

WebGPU support enters through **`delegate::vulkan`** and
**`delegate::gpu-auto`**. Two paths:

### 4.1 Native path — `wgpu` on the desktop

ExecuTorch has a Vulkan backend (`backends/vulkan/` in
`pytorch/executorch`). On a desktop native embedder we can:

1. Ship a build of ExecuTorch compiled with Vulkan support.
2. Ship the native `wgpu` runtime (which itself talks to the platform Vulkan / Metal / DirectX driver).
3. When the caller asks for `delegate::vulkan`, our native embedder does nothing special beyond passing the backend-options map — ExecuTorch's Vulkan backend talks directly to the platform driver.

`wgpu` is only involved if we want to **share GPU context** with other
wasm capabilities (say, a WebGPU-driven renderer). Contract for that
sharing is deferred to a v0.2 `browser:webgpu` interop story.

### 4.2 Browser path — `browser:webgpu` on wasm

The wasi:nn satisfier in this repo
(`crates/wasi-nn-executorch-component/`) never imports `browser:webgpu`
directly — it imports the Layer-1 primitive
`host:executorch-runtime`, which is where the delegate selector lives.
The **native embedder decides** whether to fulfill `delegate::vulkan`
via `wgpu` (native) or via a `browser:webgpu` proxy (browser). Two
embedder shapes:

- **`executorch-runtime-native`** (this crate) — native only. Ignores browser scenarios. Route: `delegate::vulkan` → ExecuTorch Vulkan backend → platform driver.
- **Hypothetical `executorch-runtime-browser`** (v0.2+) — imports `browser:webgpu`, forwards ExecuTorch's Vulkan calls onto WebGPU compute shaders. This requires an ExecuTorch build that runs in wasm, which does not exist today (see repo README §"What's deferred to v0.2+" — `executorch-runtime-component`).

#### 4.2.1 Wasm-through-WebGPU first-run measurement (2026-08-12)

The hypothetical `executorch-runtime-browser` above is no longer
hypothetical for the smoke path: the peer executorch-wasm session's
Lane 2 landed a `wasm32-wasip2` ExecuTorch build with the
WebGPU backend enabled (`EXECUTORCH_BUILD_WEBGPU=ON` +
patch 0011+), backed by cognition's
[`wasi-dawn-shim`](https://github.com/tegmentum/executorch-wasm/tree/main/crates/wasi-dawn-shim)
translating Dawn's C API to
[`browser:webgpu@0.8.0`](https://github.com/tegmentum/browser-wit/blob/main/webgpu.wit)
imports. That partitions a `webgpu_smoke.pte`
(`((a+b) * a) + b` on 4-elem fp32 tensors) into a single
VulkanBackend delegate and compiles to a 5 MB core-wasm module
with 38 `browser:webgpu/gpu@0.9.0` imports.

**First real inference through the wasm-cm + WebGPU path completed
on 2026-08-12 in ~740 ms cold / ~9 ms warm (steady-state, `--repeat`
cache-reuse) on macOS arm64, wasmtime 47.0.2, wgpu 26.0.1, Metal
backend. Output matched the torch reference exactly
(`[21, 64, 129, 216]`).**

Repro:

```sh
# 1. Component-encode the smoke's core wasm with the full world.
#    Extract the WASI-only world wasi-sdk-33 auto-embedded,
#    add browser:webgpu@0.8.0 imports, wrap the browser-wit
#    webgpu.wit as an inline package, then embed + encode.
wasm-tools component wit \
  ~/git/executorch-wasm/examples/smoke-wasi-sdk-webgpu/build/smoke.wasm \
  > /tmp/smoke-world.wit
sed -i '' 's|  export wasi:cli/run@0.2.0;|  import browser:webgpu/gpu@0.9.0;\n  import browser:webgpu/types@0.9.0;\n\n  export wasi:cli/run@0.2.0;|' /tmp/smoke-world.wit
{ cat /tmp/smoke-world.wit
  echo ""
  echo "package browser:webgpu@0.8.0 {"
  tail -n +2 ~/git/browser-wit/webgpu.wit
  echo "}"
} > /tmp/smoke-world.full.wit
wasm-tools component embed /tmp/smoke-world.full.wit \
  ~/git/executorch-wasm/examples/smoke-wasi-sdk-webgpu/build/smoke.wasm \
  --world root -o /tmp/smoke.embedded.wasm
wasm-tools component new /tmp/smoke.embedded.wasm -o /tmp/smoke.component.wasm

# 2. Run via browser-webgpu-host (cognition's satisfier binary).
~/git/browser-wit/target/release/browser-webgpu-host \
  --dir ~/git/executorch-wasm/examples/smoke-wasi-sdk-webgpu:. \
  --repeat 5 \
  /tmp/smoke.component.wasm webgpu_smoke.pte
```

Expected stdout: `SMOKE OK: webgpu forward output = 21.00 64.00 129.00 216.00`
(five times).

**Drift issues surfaced during the run, both resolved locally in
`~/git/browser-wit/`:**

1. **`browser-webgpu-host` binary was stale relative to the v0.8
   `limits` widening.** The binary at
   `~/git/browser-wit/target/release/browser-webgpu-host` (built
   2026-08-09) was compiled against a `webgpu.wit` where `limits`
   held the 13-field VTK subset. The shim (built after the
   widening at browser-wit `3d05984`, 2026-08-11) sends 31 fields,
   and wasmtime rejected the instantiation with
   `expected record of 13 fields, found 31 fields`. Rebuilt the
   host against current `webgpu.wit`; adding stub impls was
   required for the new methods
   (`adapter.{get-limits, get-features, has-feature}`,
   `device.{get-limits, create-query-set}`,
   `command-encoder.resolve-query-set`, `query-set.*`) — the
   Rust binding trait now requires them. Stubs return
   wgpu-default limits, empty features, and trap on
   `resolve-query-set` (the compute-path smoke doesn't exercise
   query pools; ExecuTorch's `WebGPUQueryPool` is bench-only,
   `WEBGPU_TIMESTAMP_QUERY`-gated).

2. **wasi-dawn-shim double-drops `CommandBuffer` handles under
   canonical ABI's `list<own<...>>` semantics.** The shim's
   `wgpuCommandBufferRelease` calls
   `[resource-drop]command-buffer` on `h->wit_handle` after
   `wgpuQueueSubmit` — but `queue.submit` under
   `list<own<command-buffer>>` transfers ownership at the ABI
   boundary, removing the handle from the guest's own-handle
   table. The second drop trips wasmtime's guest-side handle
   table lookup ("unknown handle index"). **Fix landed locally
   in `browser-wit/webgpu.wit`**: `device.submit` signature
   changed from `list<command-buffer>` (implicit own) to
   `list<borrow<command-buffer>>`, matching the shim's
   independent-release semantics. Wire ABI is unchanged (i32
   handle either way); only the ownership tracking differs, so
   no guest-side recompile is needed as long as the re-embed
   uses the updated WIT. Local WIT change — not yet pushed.
   Alternate landing site: fix the shim in
   `~/git/executorch-wasm/crates/wasi-dawn-shim/src/webgpu_impl.c`
   `wgpuCommandBufferRelease` to null out `h->wit_handle` after
   submit; either lands the fix cleanly.

**Rebuild required for the browser-webgpu-host binary too** — the
local `webgpu.wit` change flows through `wasmtime::component::bindgen!`
so the host trait signatures move; the binary in this repo's
current `target/release/` was rebuilt as part of the same
session.

Cold-vs-warm split (from the `--repeat 5` output):

| Phase | Cost | Amortization |
|---|---:|---|
| `Component::from_file` (5.1 MB parse) | ~613 ms | once per process |
| `Linker::new + add_to_linker` | 0.12 ms | once per process |
| `Store + HostState + Instance` create | 0.10-0.24 ms | per iteration |
| Guest `wasi:cli/run.run()` (Module::forward + WebGPU submit + readback) | 8.2-26.5 ms | per iteration (warm floor ~8.2 ms) |

**Cold-start mitigation, landed 2026-08-12.** The ~613 ms
`Component::from_file` line above dominates the cold subprocess wall
of every wasmtime-consumer bench that spins up a fresh process per
iteration. It is now opt-in-collapsible to ~64 ms (13.8× on cache
hit, measured at load-avg ~11-19 on 15 MB ORT-wasm) via wasmtime
47's built-in content-addressed code cache:

- `browser-webgpu-host --cache-dir PATH ...` (env
  `BROWSER_WEBGPU_HOST_CACHE_DIR=PATH` for the flag-free
  equivalent) — see
  [`../../browser-wit/browser-webgpu-host/README.md`](../../browser-wit/browser-webgpu-host/README.md)
  "Cold-start mitigation" section.
- `executorch-native-host --cache-dir PATH ...` (env
  `EXECUTORCH_NATIVE_HOST_CACHE_DIR=PATH`) — same interface, same
  invalidation contract, both cognition-side and browser-wit-side
  sharing the same wasmtime `Cache` + `CacheConfig` primitives.
- `scripts/bench-wasi-nn-executorch-adopt.sh` reads
  `EXECUTORCH_NATIVE_HOST_CACHE_DIR` when set and threads it
  through the per-iteration host invocation; iter 1 pays the
  cold parse + compile + serialize, iter 2..N deserialize.

Cache key is SHA(wasm) + hash(wasmtime compile settings) via
wasmtime's `HashedEngineCompileEnv`, so a wasmtime upgrade
invalidates entries automatically — no stale-code hazard. Off by
default; the row above stays at its pre-mitigation baseline for
cold-of-day comparability. Full mitigation ledger entry:
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) row
`COMPONENT-FROM-FILE-CACHE`.

Warm iteration wall (iters 3-4): **8.4-9.1 ms**. The 26.5 ms
outlier on iter 0 is first-of-process wgpu Metal shader compile
+ first adapter/device request, which the `--repeat` cache-reuse
model deliberately leaves inside the timed region (each iteration
gets a fresh `HostState` = fresh `wgpu::Instance`, matching a
subprocess-per-iteration caller's view). Follow-up
[`cross-provider-shootout.md`](cross-provider-shootout.md) §6.1
G21 lists the discipline gaps (no load-avg stamp, no BENCH: line,
3-op fp32 smoke instead of MobileNetV2) that need closing before
this row can enter cross-provider ratio quoting.

### 4.3 Manifest capability advertising

The wasi:nn satisfier's `provider-manifest.json` already lists
`gpu:webgpu?` in `enhanced-by`. When a native embedder wires the
Vulkan delegate through wgpu / browser:webgpu, the embedder itself
advertises `cap:gpu` in its own manifest. No new WIT arms needed.

## 5. Build story

### 5.1 What a user needs to compile / link this crate

**Required:**
- Rust ≥ 1.85 (edition 2024, `executorch` MSRV).
- clang on `PATH` — bindgen shells out to it.
- A C++17 compiler — cxx-build shells out.
- ExecuTorch C++ built from `pytorch/executorch` in a mode that exposes the static libs the crate expects. Set `EXECUTORCH_RS_EXECUTORCH_LIB_DIR=/path/to/executorch/cmake-out/` (or wherever the built `.a` files land).

**Optional escape hatches:**
- `EXECUTORCH_RS_LINK=0` — disables the C++ link entirely. Docs / typechecking only. `cargo build` still compiles the Rust surface; `cargo test` fails at link time.
- `EXECUTORCH_RS_C10_HEADERS_DIR` — override the default `third-party/executorch/runtime/core/portable_type/c10` header path.

### 5.2 CI story (deferred)

Real CI needs an ExecuTorch build baked into a runner image. Two options:

- **Docker image with pre-built ExecuTorch.** Deferred to whichever repo ends up owning this crate (cognition, likely).
- **Skip native tests, run only the wasm satisfier tests.** What this repo does today — the wasi:nn satisfier is `#[cfg(target_family = "wasm")]`-gated and its integration test uses `internal-error("not yet implemented")` from the Layer-1 side.

### 5.3 Local verify recipe (for the first end-to-end test)

```sh
# Get ExecuTorch source + build a minimal runtime with xnnpack.
git clone --recursive https://github.com/pytorch/executorch
cd executorch
./install_requirements.sh
cmake -S . -B cmake-out \
  -DEXECUTORCH_BUILD_XNNPACK=ON \
  -DEXECUTORCH_BUILD_EXTENSION_MODULE=ON
cmake --build cmake-out --target install -j

# Export EXECUTORCH_RS_EXECUTORCH_LIB_DIR.
export EXECUTORCH_RS_EXECUTORCH_LIB_DIR="$PWD/cmake-out/lib"

# Build our crate.
cd /Users/zacharywhitley/git/executorch-wasm
cargo build -p executorch-runtime-native

# Export a trivial .pte from PyTorch and run our smoke test.
# (Follow-up work — fixture landing not part of scaffolding pass.)
```

## 6. Where the crate should ultimately live

**Recommendation: cognition,** as a third `.rs` module inside
`wasmos-host-primitives-w47` (following the pattern of the existing
`onnx.rs` and `tvm.rs` there), feature-gated so ExecuTorch's C++
link isn't imposed on ort/tvm consumers.

Ranked options:

1. **✓ Cognition, folded into `wasmos-host-primitives-w47`.** Third
   `.rs` file (`executorch.rs`) alongside `onnx.rs` and `tvm.rs`. Add
   a `provider-executorch` feature that gates the `executorch` dep and
   the module. Matches the exact shape the ORT / TVM primitives
   already live in; one added file, one added feature; zero new
   crates. Downside: cognition's `wasmos-host-primitives-w47` grows a
   heavy build-time dep behind a feature — users who don't set the
   feature see zero extra cost.

2. **Cognition, standalone `wasmos-host-primitives-executorch-w47`.**
   Mirror the version-pin naming convention exactly and let cognition
   grow a fourth crate at the same layer. Cleaner isolation of the
   C++ build story (a broken ExecuTorch install can't cascade into
   ORT/TVM CI). Downside: another crate to maintain, another Cargo
   feature to plumb through the `-wasmos-linked` embedders.

3. **This repo (`executorch-wasm`) permanently.** Keeps ExecuTorch's
   build baggage out of cognition entirely. Downside: cognition's
   embedders would gain a cross-repo path dep, breaking cognition's
   self-contained CI.

4. **wasmos.** Wrong layer — wasmos is the runtime, not the
   inference-primitive vendor. Cognition owns the inflect / detect /
   embed pipelines; ExecuTorch is a sibling primitive to those.

The scaffolding lands in this repo per the task's constraint
("scaffold + design in `docs/native-embedder-design.md`"). The crate's
Cargo.toml header calls out both option 1 and option 2 as valid
relocation targets so whoever moves it can pick.

## 7. Test plan (v0.2+)

Ranked by effort:

1. **Unit tests for name synthesis and index resolution.** ✓ In the scaffold (`native/names.rs`).
2. **Unit test for delegate → backend-options mapping.** ✓ Landed 2026-08-27 in `native/backend_options.rs`. 9 tests cover: `None`/`Cpu`/`GpuAuto` → `Ok(None)`; `Xnnpack` → `"XnnpackBackend"`, `Coreml` → `"CoreMLBackend"`, `Metal` → `"MetalBackend"`, `Mps` → `"MPSBackend"`, `Vulkan` → `"VulkanBackend"` — each with an empty options slice and a single map entry; plus a dedup guard so a future copy-paste regression can't silently alias two arms to the same backend ID. Runs with `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` pointing at `~/git/executorch/pip-out/temp.macosx-*/cmake-out/`.
3. **Smoke test with a trivial .pte program.** ✓ Landed 2026-08-27 in `crates/executorch-runtime-native/tests/identity_smoke.rs`. Fixture: `~/git/cognition-models/mobilenet-v2-executorch/identity.pte` (generated by that directory's `export_identity.py` — `def forward(x): return x` exported at 1×4 f32 via `torch.export.export` + `to_edge_transform_and_lower` + `to_executorch`). The test exercises `HostSession::load(bytes, None)` → `method_names()` (expects `["forward"]`) → `input_names("forward")` (expects `["input_0"]`) → `output_names("forward")` (expects `["output"]` — single-output naming convention per `native/names.rs`) → `run("forward", [1×4 f32])` and asserts the output's shape, dtype, and byte-identical values match the input — the identity function makes any wire divergence (dtype punning, layout swap, off-by-one) directly observable. Gates on `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` + fixture presence and prints a `test skipped:` line when either is missing (matching the `session_cache_hit.rs` skip discipline).
4. **Delegate smoke test.** ✓ Landed 2026-08-27 in `crates/executorch-runtime-native/tests/xnnpack_delegate_smoke.rs` (2 tests, both fully asserting). (a) `xnnpack_delegate_on_unpartitioned_pte_is_a_safe_noop` — loads `identity.pte` with `Some(Delegate::Xnnpack)`, runs it, asserts byte-identical output; regression-guards the documented `LoadBackendOptionsMap` filter-not-switch semantic (the WIT `delegate` docstring + `native/backend_options.rs` arm comments). (b) `xnnpack_delegate_produces_identical_results_on_partitioned_pte` — dual-loads `mobilenet_v2.pte` (genuinely XNNPACK-partitioned per `export_mobilenet_v2.py`) with `None` vs `Some(Delegate::Xnnpack)`, runs both against a deterministic zero input, and asserts BOTH runs produce bit-identical 1000-logit outputs. The "numeric equivalence" clause was originally deferred because `executorch-sys` 0.12 doesn't expose an `xnnpack` feature — CLOSED 2026-08-27 by porting `executorch-bench-native/build.rs`'s backend-linking discipline into `executorch-runtime-native/build.rs` (see that file's head comment for the transitive-dep chain).
5. **CoreML smoke test.** ✓ Landed 2026-08-27 in `crates/executorch-runtime-native/tests/coreml_delegate_smoke.rs` (2 tests, macOS-only via `#[cfg(target_os = "macos")]`). Mirrors the XNNPACK arm's structure: (a) `coreml_delegate_on_unpartitioned_pte_is_a_safe_noop` — identity `.pte` under `Some(Delegate::Coreml)` returns byte-identical output; (b) `coreml_delegate_load_path_is_symmetric_on_partitioned_pte` — dual-loads `mobilenet_v2_coreml.pte` (genuinely CoreML-partitioned per `export_mobilenet_v2_coreml.py`) with `None` vs `Some(Delegate::Coreml)`, both `HostSession::load` calls succeed. The `build.rs` fix landed for §7.4 also links `libcoremldelegate.a` + `CoreML` / `Foundation` / `Accelerate` frameworks + `libsqlite3` — so unlike the pre-fix XNNPACK deferral, this test hits a real registered CoreML backend at load time. Run-side numeric equivalence NOT asserted for CoreML: unlike XNNPACK's deterministic fp32 kernels, CoreML routes through Neural Engine / GPU whose numeric behavior can vary across macOS versions + device generations; the load-symmetry check is what the sibling backend-linking work unblocks.
6. **Multi-input / multi-output fixture.** ✓ Landed 2026-08-27 in `crates/executorch-runtime-native/tests/multi_io_smoke.rs`. Fixture `~/git/cognition-models/mobilenet-v2-executorch/multi_io.pte` (generated by that directory's `export_multi_io.py`) — a two-input two-output module `def forward(x, y): return (x + y, x - y)` on 1×4 f32. Original 2026-08-27 landing used a `(y, x)` SWAP as a workaround because arithmetic ops need `aten::add.out` / `aten::sub.out` portable kernels that weren't linked; the same-day follow-up **promoted the fixture back to arithmetic** by adding `optimized_native_cpu_ops_lib` + `optimized_portable_kernels` + `kernels_util_all_deps` (whole-archived) to both `executorch-runtime-native/build.rs` and its bench-native sibling. Test asserts: `method_names() == ["forward"]`; `input_names("forward") == ["input_0", "input_1"]`; `output_names("forward") == ["output_0", "output_1"]` (the multi-output naming branch — `synth_output_names_multi_is_zero_indexed` — that `identity_smoke.rs`'s single-output branch doesn't exercise); and `run("forward", [input_0=[1,2,3,4], input_1=[10,20,30,40]])` returns `output_0 == [11,22,33,44]` (sum) and `output_1 == [-9,-18,-27,-36]` (diff) bit-identically. Any input / output positional-order desync or wrong-kernel routing surfaces immediately as an arithmetic mismatch.

## 8. Open questions

Refreshed 2026-08-27 after §7 item 2 landed. Each still lands as "Defer", but with fresher context for the next reviewer.

- **How do we surface ExecuTorch's per-op profiler output (etdump)?** Not in the v0.1 WIT. Two plausible shapes: (a) a `session::profile(method) -> list<profile-record>` arm returning a structured summary at call time, or (b) a sidecar `wasi:observability`-style binding the guest opts into. Current status: no active caller — the bench crate (`executorch-bench-native`) measures wall-clock without needing per-op detail, and nothing on the wasi:nn satisfier side asks for it. Revisit when a caller shows up. **Defer.**
- **Do we need `Module::forward()` as a shortcut?** WIT contract says `session::run(method, ...)` — the caller always names the method. Simpler surface; keep it. **Confirmed keep.**
- **Session cache.** Cognition's `SessionCache` (`crates/inflect-ort-kernel/src/cache.rs`) is name-keyed — the WIT is bytes-keyed. The wasi:nn satisfier layer above handles graph-name → session-handle mapping, and the Phase 6.1 tiered-VM handles inside `runtime::session` mean a hot `.pte` blob lives in a `BlobArena` region rather than being re-copied per call — the practical cache miss cost is already lower than when this question was first logged. Revisit only if a caller shows measurable re-load cost that's not covered by tiered-VM residency. **Defer.**
- **`no_std` builds.** `executorch` supports `no_std` + `alloc`. We drop it (we're linking wasmtime, which requires std). **Confirmed drop.**
