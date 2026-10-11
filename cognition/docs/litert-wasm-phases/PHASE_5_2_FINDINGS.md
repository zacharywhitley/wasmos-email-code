# Phase 5.2 Findings — threaded lane on `wasm32-wasip1-threads`

## Status

**Scaffold LANDED. End-to-end componentization + bench BLOCKED by tooling.**

Phase 5.2 targets the threaded LiteRT lane: rebuild the wasi-sdk
archives under `wasm32-wasip1-threads` (real pthreads via wasi-libc-pthread)
and produce a `litert-runtime-component.wasm` that fans Ruy's CPU-reference
matmul / conv work across `std::thread` instances backed by `pthread_create`.

The wasm-side machinery **compiles and links cleanly**:

- `bash scripts/build-wasi-sdk.sh --clean --threads` produces
  `libtensorflowlite_c.a` (220 KB) and `libtensorflow-lite.a` (5.9 MB)
  under `cmake_build_wasi_sdk_threads/`. The archives declare undefined
  `pthread_create` / `pthread_join` / `pthread_mutex_*` symbols
  (~9 total) satisfied by wasi-sdk's
  `wasm32-wasip1-threads/libpthread.a`.
- `cargo build --release --target wasm32-wasip1-threads -p litert-runtime-component`
  produces a valid 3.3 MB core wasm module. Imports declared:
  - `env::memory (memory 19 16384 shared)` — threads shared memory.
  - `wasi_snapshot_preview1::*` — 18 standard preview1 imports.
  - `wasi::thread-spawn` — WASI-threads-spawn.
  - `[export]host:litert-runtime/runtime@0.1.0::[resource-new/drop]session` —
    wit-bindgen intra-component resource-management ABI.

The Ruy code path in `libtensorflow-lite.a` uses `std::thread` (via libc++
compiled with `-pthread`), which resolves to `pthread_create` → `wasi::thread-spawn`
at the wasm-side. `TfLiteInterpreterOptionsSetNumThreads(options, N)` is
wired into `LitertSession::load` via a new `LITERT_NUM_THREADS` environment
variable (default 1, matching Phase 4.5 baseline).

The end-to-end path — compose the runtime component with cognition's
`wasi-nn-litert-component` satisfier + `wasi-nn-litert-mobilenet-smoke`
consumer, run through `wasmtime run`, observe multi-thread speedup —
**cannot proceed** because of a three-layer tool-support gap.

## Blocker: WASI-threads has no component-model integration in the current toolchain

Verified against wasm-tools 1.254.0, wasmtime 47.0.2, cargo-component 0.21.1,
wac 0.10.1, wasi-sdk 33.0.

### Blocker 1: `wasm-tools component new` cannot componentize a threaded core module

```
$ wasm-tools component new litert_runtime_component.wasm \
      --adapt wasi_snapshot_preview1.reactor.wasm \
      -o litert_runtime_component.component.wasm
error: failed to encode a component from module

Caused by:
    0: failed to decode world from module
    1: module was not valid
    2: failed to resolve import `wasi::thread-spawn`
    3: module requires an import interface named `wasi`
```

The p1→p2 adapter (`wasi_snapshot_preview1.reactor.wasm` from
`wasi-preview1-component-adapter-provider` 46.0.1) handles standard wasi
preview1 imports but has NO translation for `wasi::thread-spawn`. That
preview1 import is defined by the wasi-threads proposal (separate from
preview1 base) and has no wasi:threads/* preview2 equivalent — the
component-model-threading proposal (🧵) is the eventual replacement
but is not stable.

No alternative adapter exists. `--import-name wasi::thread-spawn=...`
remapping doesn't help either — the import is unadapted at the WIT-decoding
step, before renaming applies.

### Blocker 2: `cargo-component build --target wasm32-wasip1-threads` link failures

`cargo component build` invokes `cargo build` for the specified target AND
apparently for its `wasm32-wasip1` default in the same pass (both build.rs
invocations fire — one with `TARGET=wasm32-wasip1-threads` (succeeds), one
with `TARGET=wasm32-wasip1` (attempts to relink against
`cmake_build_wasi_sdk/`)). If the base tree has libXNNPACK.a present from
a prior `--with-xnnpack` build, the wasip1 leg fails at FP16 SIMD
resolution and cargo-component reports overall failure — even though the
threaded core wasm was produced successfully at
`target/wasm32-wasip1-threads/release/deps/litert_runtime_component.wasm`.

Workaround: run plain `cargo build --release --target wasm32-wasip1-threads`
directly (bypasses cargo-component's dual-target build orchestration).
Produces the same core wasm module. But it's still not a component — see
Blocker 1.

### Blocker 3: `wasmtime run -S threads` is REMOVED in wasmtime 47

```
$ wasmtime run -S threads=y core-module.wasm
Error: the `-Sthreads` flag is no longer supported

$ wasmtime run -W threads=y -W shared-memory=y core-module.wasm
Error: failed to instantiate ...
Caused by:
    1: unknown import: `env::memory` has not been defined
```

Older wasmtime versions offered `-S threads=y` as a batteries-included
mode that auto-provided a shared memory + a `wasi::thread-spawn` impl for
raw preview1 core modules with wasi-threads. Wasmtime 47.0.2 has removed
that flag; `-W threads=y` toggles the wasm-proposal validator only. Running
a threaded core module now requires an embedder to construct the shared
memory + thread-spawn linker bindings manually — a bespoke wasmtime host.

Wasmtime documents `-S threads` as "Implies preview2=false" in `-S help`
though the flag itself no longer works — the help text is stale.

### The intersection

The combination of all three blockers eliminates every viable end-to-end
path for the composed threaded lane:

1. Component + wac plug + `wasmtime run`: **blocker 1** (no adapter).
2. Raw core module + `wasmtime run -S threads`: **blocker 3** (flag removed).
3. Raw core module + custom wasmtime host: possible in principle but the
   module also imports wit-bindgen's `[export]host:litert-runtime/runtime@0.1.0::[resource-new/drop]session`
   intra-component ABI functions — those are satisfied by the component-model
   instantiation, not by any core-wasm import. Satisfying them from a
   custom host means reimplementing wit-bindgen's canonical ABI outside
   componentization, which is a substantial (and fragile) diversion from
   the "wasm inference all the way down" pattern.
4. Component-model-threading (🧵) via `-W component-model-threading=y`:
   proposal is not stable; wasmtime's implementation is skeletal (accepts
   the flag but the surface it exposes doesn't extend to core-module
   thread spawn).

## What landed vs what waited

### Landed

1. `scripts/build-wasi-sdk.sh` — added `should_apply_patch` gating so
   patches with `X-Apply-In: xnnpack` are skipped when `--with-xnnpack`
   is off. Under `--threads` (without `--with-xnnpack`), only patches
   0001, 0002, 0006, 0007, 0008, 0009, 0010 fire — 0003/0004/0005
   (XNNPACK-specific) are skipped. This makes `--threads` builds
   independent of concurrent XNNPACK-related work in the patch series.
2. `crates/litert-runtime-component/build.rs` — TARGET-driven build-dir
   selection: `TARGET=wasm32-wasip1-threads` reads from
   `cmake_build_wasi_sdk_threads/` and adds `-lpthread` (matches the
   9 undefined `pthread_*` symbols the threaded archives declare).
   Other targets read from `cmake_build_wasi_sdk/` unchanged.
3. `crates/litert-runtime-component/src/lib.rs` — `LITERT_NUM_THREADS`
   env var read at `LitertSession::load` time, passed to
   `TfLiteInterpreterOptionsSetNumThreads`. Default 1 preserves
   Phase 4.5 byte-for-byte argmax parity.
4. `cmake/wasi-sdk-toolchain-threads.cmake` — pre-existing from Phase 3c
   (unchanged this pass); enables `PTHREADPOOL_WASI_THREADS=ON`,
   targets `wasm32-wasip1-threads`, injects `-pthread`.
5. `patches/0010-pthreadpool-wasi-threads-real-impl.patch` — pre-existing
   from Phase 3c (unchanged this pass); switches pthreadpool source-list
   selection from `src/shim.c` (single-thread stub) to
   `src/portable-api.c` + `src/memory.c` + `src/pthreads.c` (real
   threaded impl) under `PTHREADPOOL_WASI_THREADS=ON`. Only fires when
   pthreadpool is being built (i.e. `--with-xnnpack`), which is
   out-of-scope for Phase 5.2.

### Waited (blocked, not attempted)

1. Cognition-side compose script `compose-wasi-nn-litert-static-cpu-threads.sh` —
   blocked at Blocker 1. Would `wac plug` a threaded runtime component into
   the wasi-nn satisfier + smoke consumer chain; the runtime component
   cannot be produced due to Blocker 1.
2. Cognition-side bench script `bench-wasi-nn-litert-static-cpu-threads.sh` —
   blocked. Nothing to bench.
3. Bench numbers at threads=1/2/4 — blocked; no runnable artifact.

## Support matrix

| Layer | State | Blocker |
|-------|-------|---------|
| `wasi-sdk 33 --threads` toolchain (wasm32-wasip1-threads) | works | — |
| `bash scripts/build-wasi-sdk.sh --clean --threads` | works | — |
| `libtensorflowlite_c.a` + `libtensorflow-lite.a` threaded | works | — |
| `rustup target add wasm32-wasip1-threads` | works | — |
| `cargo build --release --target wasm32-wasip1-threads` | works | — |
| `cargo component build --target wasm32-wasip1-threads` | fails | Blocker 2 (fixable by using plain cargo) |
| `wasm-tools component new --adapt <p1-adapter>` on threaded core | fails | Blocker 1 (no wasi::thread-spawn adapter) |
| `wac plug` on the (non-existent) component | N/A | Blocker 1 |
| `wasmtime run -S threads=y raw-module.wasm` | fails | Blocker 3 (`-S threads` removed) |
| `wasmtime run -W threads=y -W shared-memory=y raw-module.wasm` | fails | Blocker 3 (no auto-provided env::memory) |
| Custom wasmtime host for raw threaded module | fails | Blocker 3 + wit-bindgen resource ABI unsatisfiable outside components |

## Phase 5.2+ candidates

Sorted by "unblocks the composed threaded lane":

1. **wasi-thread-spawn -> component adapter**. The load-bearing missing
   piece. Would be a new adapter shipped alongside
   `wasi_snapshot_preview1.reactor.wasm` that translates
   `wasi::thread-spawn` (preview1 wasi-threads) to
   `wasi:threads/thread-spawn@0.2.x` (preview2 equivalent, once such an
   interface is defined). Requires the wasi:threads preview2 WIT to be
   specified first — currently the component-model-threading proposal
   is the presumptive replacement but is not stable. Not something
   cognition can build without upstream progress.

2. **wasmtime `-S threads` re-add / equivalent**. Reintroduce the
   auto-shared-memory + auto-thread-spawn shim for raw preview1 modules.
   This is a wasmtime regression — the flag was removed without a
   documented replacement. Filing upstream would be the cheapest
   unblock for raw-module benching (though still leaves the
   composed-component path blocked on adapter progress).

3. **Component-model-threading (🧵) end-to-end**. Track the proposal;
   once wasmtime + wit-bindgen support it, cargo-component can produce
   components that thread natively (no wasi::thread-spawn detour).
   Would supersede blockers 1 + 3 simultaneously.

4. **Custom wasmtime host that satisfies wit-bindgen resource ABI +
   wasi::thread-spawn + shared memory**. Substantial engineering —
   reimplements the componentization boundary from scratch — but is
   the only path that could produce actual bench numbers under the
   current toolchain. Not recommended (the "hack around it" the Phase
   5.2 task charter explicitly declines).

5. **Fallback: pthreadpool with `--with-xnnpack --threads`**. Even
   without composing the runtime component, the XNNPACK-lane pthreadpool
   arm (patches 0006 + 0010) can be exercised via the executorch peer's
   smoke examples (which already ship threaded xnnpack smoke tests under
   `examples/smoke-wasi-sdk-xnnpack-threads/`). Establishes pthreadpool
   real-thread performance data-points without going through
   cognition-side composition. Out of scope for Phase 5.2 which focused
   on CPU-reference (Ruy) threading.

## Commits landed

litert-wasm (direct push to main, no PR per phase discipline):

- `feat(litert-runtime-component): threaded lane scaffold on wasm32-wasip1-threads`
- `docs(phase-5-2): findings — threaded core-module compiles, componentization blocked on wasi-thread-spawn adapter gap`

Cognition: no commits this phase (compose + bench scripts blocked on
Blocker 1; nothing to land locally).

## Repos + pins

| Repo | Pin | Notes |
|------|-----|-------|
| litert-wasm | HEAD after Phase 5.2 commits | Threaded build recipe + scaffold. |
| cognition | branch main, HEAD (unchanged) | No Phase 5.2 scripts landed. |
| LiteRT | HEAD `f6745779` | wasi-sdk archives at both `cmake_build_wasi_sdk/` (base) and `cmake_build_wasi_sdk_threads/` (Phase 5.2). |
| wasi-sdk | 33.0+m at `~/wasi-sdk` | wasm32-wasip1-threads/libpthread.a present. |
| rustup | wasm32-wasip1-threads component installed | via `rustup target add wasm32-wasip1-threads`. |
| cargo-component | 0.21.1 | Does NOT cleanly build wasm32-wasip1-threads targets — see Blocker 2. |
| wasmtime | 47.0.2 | `-S threads` REMOVED; `-W threads=y` alone insufficient. |
| wasm-tools | 1.254.0 | No wasi::thread-spawn adapter — Blocker 1. |
| wac | 0.10.1 | Composition unblocked once componentization works. |

## Status as of 2026-08-23 (deferral re-verification)

Re-checked all three blockers ~7 months after this phase originally
landed. **All still real.** The threaded lane remains parked; production
perf ships via the Phase 5.1 XNNPACK single-thread lane, which already
beats any plausible 4-thread Ruy target.

### Blocker 1 — wasm-tools wasi-thread-spawn → component adapter

Still absent. Timeline since Phase 5.2:

- Installed wasm-tools: **1.254.0** (unchanged).
- Latest on crates.io: **1.257.1** (2026-08-19). Three minor releases
  newer, **none** add the preview1 `wasi::thread-spawn` adapter this
  phase needs.
  - 1.255.0 added component-model-threading-adjacent items:
    "support cooperative multithreading ABI in `wit_component::linking`"
    (PR #2581) and "fix table resolution for `thread.new-indirect`
    intrinsic calls." Both are for the **component-model-threading (🧵)
    proposal** — different feature entirely.
  - 1.256.0 / 1.257.x: TLS-scheme tweaks for wasip3, wide-arithmetic
    default. No threads-adapter work.
- **wasm-tools issue #1674** ("`wit-component` should accept modules
  with shared memories") — the load-bearing upstream tracker — is
  still **OPEN** with **no activity in ~2 years** (last update
  2024-07-17).

### Blocker 2 — cargo-component wasm32-wasip1-threads support

Unchanged; adapter gap upstream is the same as Blocker 1.

### Blocker 3 — runtime support for componentized threaded wasm

Ecosystem-wide runtime failure documented in
`docs/perf-mitigation-plan.md` §12 (2026-08-11):

- wasmtime 47 removed `-S threads`. **48.0.0** (2026-08-20) release
  notes: no restoration.
- wasmtime 33 / 26 / 25 + wasmer 7.2.1: trap at
  `call_indirect table[1] uninitialized element`.
- wasmedge: no impl.
- WAMR: not built with SHARED_MEMORY.

So even if wasm-tools shipped the adapter tomorrow, there is no
runtime today that would execute the resulting componentized
threaded wasm.

### Workaround-wins-anyway math

Phase 5.1 XNNPACK single-thread on MobileNetV2:
`inference_median_ms=56.05` — ~20× faster than CPU-reference single-
thread (1117 ms), within 1.55× of native XNNPACK (36 ms). A 4-thread
Ruy target would peak near ~280 ms; single-thread XNNPACK already
beats it by 5×. Threading Ruy to close the wasm gap is moot.

### Recommendation

Keep this phase's scaffold parked. Revisit only if BOTH of:

1. wasm-tools #1674 closes (or an equivalent PR lands adding the
   `wasi::thread-spawn` → component adapter), AND
2. At least one runtime restores componentized threaded wasm
   execution (wasmtime `-S threads` back on, or an alternative
   under component-model-threading stabilization).

Until both flip, the Phase 5.1 XNNPACK single-thread lane is the
production posture.
