# Phase 5.5b Findings — Build-system integration for folding litert-wasm into cognition

Companion to 5.5a (layout mapping) and 5.5c (WIT / satisfier wiring).
Scoped to the build surface: env-var contract, script API, patches
discipline, vendored deps, macOS/Linux split. Filesystem placement is
5.5a's problem; interface described here in terms of what cognition
must *invoke* and what env vars it must *hand over*, not where files
sit.

## Build Surface Inventory

Litert-wasm ships four bootable build entry points, in order of
dependency:

| Entry | Purpose | Output artifact | Env inputs |
|---|---|---|---|
| `scripts/build-tflite-c.sh` | Native `libtensorflowlite_c.{dylib,so}` for `litert-runtime-native`. Applies patch 0001 only. | `$BUILD_DIR/libtensorflowlite_c.{dylib,so}` | `LITERT_SRC`, `BUILD_DIR`, `LITERT_DEPS_DIR`, `JOBS`, `TFLITE_ENABLE_XNNPACK` |
| `scripts/build-wasi-sdk.sh` | wasm32-wasip2 static `.a` set for `litert-runtime-component`. Applies full patch series 0001-0009 (+0010 with `--threads`). Two toolchain arms via `--threads`. Warm-cache reuse via `FETCHCONTENT_SOURCE_DIR_<UPPER>` pins pointing at native's populated deps. | `$BUILD_DIR/libtensorflowlite_c.a`, `_deps/xnnpack-build/libXNNPACK.a`, `pthreadpool/libpthreadpool.a`, `tensorflow-lite/libxnnpack-delegate.a` | `LITERT_SRC`, `WASI_SDK_PREFIX`, `NATIVE_BUILD`, `LITERT_DEPS_DIR`, `TENSORFLOW_SRC`, `HOST_TOOLS_DIR`, `JOBS` |
| `cmake/wasi-sdk-toolchain.cmake` | Delegates to `$WASI_SDK_PREFIX/share/cmake/wasi-sdk-p2.cmake`, adds LiteRT-specific compile/link toggles. | Toolchain file consumed by build-wasi-sdk.sh. | `WASI_SDK_PREFIX` + five `LITERT_WASI_EMULATE_*` toggles + `LITERT_XNNPACK_NO_FILE_MAPPING` |
| `cmake/wasi-sdk-toolchain-threads.cmake` | `wasm32-wasip1-threads` variant. Force-sets `PTHREADPOOL_WASI_THREADS=ON` as cache var so patch 0010's real-pthreads gate fires. | Same interface as above; downstream sees `LITERT_WASM_WASI_THREADS=ON`. | Same as single-thread arm. |

`scripts/download-fixture.sh` is trivial (curl to `tests/fixtures/`) —
not part of the fold's critical path; can retire in favor of
cognition's existing `scripts/fetch-ci-models.sh`.

`justfile` — parallel-only cognition equivalent; recipes match
cognition's per-crate `build-<crate>.sh` shell-script discipline.
Retire on fold, migrate the `bench-native` recipe into a new
`scripts/bench-litert-native.sh` mirror.

## Env Contract

Three axes of env-var namespace collision to resolve at fold time.

### Axis A — sibling-repo pointers (retire on fold)

| Current | Post-fold |
|---|---|
| `LITERT_WASM_ROOT` (default `$HOME/git/litert-wasm`) | Retire. Paths become in-tree. |
| `--manifest-path "$LITERT_WASM_ROOT/Cargo.toml"` in compose scripts | Retire. Cargo sees crates via the workspace `members = ["crates/*"]` glob. |

### Axis B — build-artifact locations (rename, drop prefix)

| Current | Post-fold |
|---|---|
| `LITERT_WASI_SDK_BUILD_DIR` (compose scripts read) | `LITERT_WASI_BUILD_DIR` — drops the redundant `_SDK_` infix; matches ExecuTorch peer's `EXECUTORCH_WASI_BUILD_DIR` convention. |
| `BUILD_DIR` (build-wasi-sdk.sh writes) | Unchanged interface; the build script keeps its `BUILD_DIR` name (that's an internal script-local var). Cognition compose scripts pass `LITERT_WASI_BUILD_DIR=$(pwd)/target/litert-wasi-sdk` explicitly. |
| `NATIVE_BUILD` (default `$LITERT_SRC/cmake_build_c_api`) | Unchanged interface. Both scripts already agree. |
| `LITERT_DEPS_DIR` | Unchanged. Cache-key pin for warm reuse. |
| `TENSORFLOW_SRC` | Unchanged. Reuses ~962 MB tensorflow-src across builds. |
| `HOST_TOOLS_DIR` | Unchanged. Reused host `flatc` from native tree. |

### Axis C — cognition-side additions (already present, wire in)

| Var | Source | Fold action |
|---|---|---|
| `WASI_SDK_DIR` (cognition CI action sets, `$RUNNER_TEMP/wasi-sdk`) | `.github/actions/install-wasi-sdk` | Alias to `WASI_SDK_PREFIX` in a wrapper step (build-wasi-sdk.sh reads the latter). One-line shim in CI: `export WASI_SDK_PREFIX=$WASI_SDK_DIR`. |
| `LITERT_LIB_DIR`, `LITERT_INCLUDE_DIR`, `LITERT_LINK` | `crates/litert-runtime-native/build.rs` | Unchanged — cognition already owns these (crate lives in `cognition/crates/litert-runtime-native`, moved before the fold). |
| `LITERT_DELEGATE` (runtime env, `xnnpack`/`ml-drift`/`cpu`) | `crates/wasi-nn-litert-component/src/lib.rs:435-443` | Unchanged. Runtime-only, not build-time. Documented in 5.4b findings. |

## Integration Points

Cognition must add or extend these call sites:

1. **New CI job `build-litert-wasi-sdk`** (linux only): install-wasi-sdk
   → `bash scripts/build-litert-wasi-sdk.sh --with-xnnpack` (relocated
   from litert-wasm's `build-wasi-sdk.sh`) → `actions/cache` keyed on
   `LITERT_SRC` HEAD + patch series digest → upload the `.a` set as an
   artifact for downstream `build-wasm-litert` job. Wall-clock: ~14 min
   cold, ~4 min with warm `_deps/` cache. Mirrors the executorch peer's
   CI shape.

2. **Extend `build-wasm` job** to include `-p wasi-nn-litert-component -p
   inference-provider-litert -p litert-runtime-component` in the
   `cargo component build` line and their basenames in the size-check
   artifacts list. `litert-runtime-component`'s build.rs (currently
   read via `--manifest-path` from a sibling checkout) needs an
   in-workspace-relative default for `LITERT_WASI_BUILD_DIR`.

3. **Compose scripts** (already exist in cognition):
   `compose-wasi-nn-litert-static-{cpu,xnnpack}.sh` retire the
   `LITERT_WASM_ROOT` guard and the `--manifest-path` cargo
   invocation; the `-p litert-runtime-component` call becomes a plain
   in-workspace build.

4. **Bench scripts** (already exist): `bench-wasi-nn-litert-static-*.sh`
   need no change beyond fixture path.

5. **Native bench**: fold `litert-wasm/justfile`'s `bench-native` into
   a new `scripts/bench-litert-native.sh` matching the
   `bench-wasi-nn-litert-cpu.sh` shape, driving `litert-bench-native`
   with `LITERT_LIB_DIR` pointed at the native build tree.

## Vendored-Dep Strategy

**LiteRT source stays external.** Peer precedent
(`EXECUTORCH_WASM_ROOT=$HOME/git/executorch-wasm`) treats the upstream
LiteRT/ExecuTorch checkout as an outside dep, not a submodule.
Rationale: LiteRT is a ~2 GB monorepo checkout including
`tensorflow-src/` (962 MB) that no one wants tracked; the CMake path
we vendor patches for is a small surface (10 patches, ~1 KB each).
Vendoring means pinning to a specific LiteRT SHA and inheriting all
future dep-update churn; the current pointer-based scheme
(`LITERT_SRC=$HOME/git/LiteRT`) leaves upstream tracking to the human
who sets `LITERT_SRC`.

**XNNPACK, pthreadpool, cpuinfo, FP16, FXdiv, kleidiai, flatbuffers,
abseil, eigen, farmhash, fft2d, gemmlowp, ml_dtypes, protobuf, ruy**
— all pulled via LiteRT's own `FetchContent`. Cognition never
mentions these directly; the patches/ series applies via
`X-Apply-In: <dep>` metadata to `$NATIVE_BUILD/<dep>/`. The apply
mechanism (`git --git-dir=/dev/null apply`) works uniformly whether
the target dir has its own `.git/` (xnnpack, cpuinfo) or was
populated by cmake's ExternalProject and is untracked
(pthreadpool-source, FP16-source, FXdiv-source, kleidiai-source).

**Collision risk with executorch-wasm's XNNPACK.** Peer builds its own
XNNPACK (`~/git/executorch-wasm/`) with a different patch set. If a
future cognition CI runs both litert and executorch wasi-sdk jobs
against the *same* `$LITERT_SRC` / `$EXECUTORCH_SRC` trees in the
same runner, the two patched-XNNPACK-source trees are separate (each
under its own `$NATIVE_BUILD`), so no collision. Only risk is if a
consumer accidentally sets `LITERT_DEPS_DIR=<peer's cache>` —
mitigate by the `FETCHCONTENT_SOURCE_DIR_<UPPER>` pin scheme that
already keeps the source trees canonical, plus a fold-time README
note.

**Patch discipline survives verbatim.** `patches/README.md`'s
`X-Apply-In` metadata routing, `git --git-dir=/dev/null apply`
mechanism, `APPLIED_PATCHES` reverse-order revert on `trap EXIT`, and
the `should_apply_patch` xnnpack gate all work identically inside
cognition's tree — none depend on being at a repo root. Only wart:
patches/README.md's introductory line "Do not check the patched
state of `~/git/LiteRT/` into any repo" becomes ambiguous after
fold (cognition IS "any repo") — reword to "the LiteRT source tree".

## macOS/Linux Split

**Cognition CI is `ubuntu-latest`.** All CI jobs run on Linux. The
install-wasi-sdk action pins `wasi-sdk-33.0-x86_64-linux.tar.gz` — no
macOS tarball path.

**Native builds** (`libtensorflowlite_c.dylib`, `.so`) work on both.
Local Mac dev builds cleanly against a Mac `wasi-sdk-33` install
(same version pin as CI, needs a manual `WASI_SDK_PREFIX` export
since the CI action doesn't ship a macOS branch).

**wasi-sdk builds** (`libtensorflowlite_c.a` etc.) work on both,
because wasi-sdk is a cross-toolchain — the host OS is orthogonal to
the wasm32-wasip2 output.

**WebGPU delegate** (5.4a finding): `libLiteRtWebGpuAccelerator.{so,dll}`
ships prebuilt for Linux/Windows/Android — no `.dylib`. Mac local dev
loses the delegate leg entirely; CPU + XNNPACK legs stay green. This
is a 5.4 problem, not a 5.5 problem — flagging here for the CI-job
matrix design: a `bench-wasi-nn-litert-ml-drift` job would be
linux-only.

**Threaded variant** (`--threads` arm, `wasm32-wasip1-threads`).
Cognition today ships no threaded wasm builds at all — no consumer
of `libpthread.a`, no wasmtime `-S threads` invocation in any bench
script. Folding the `--threads` arm is a no-op for CI; keeps working
if a future consumer wants it. `wasi-sdk-toolchain-threads.cmake`'s
sanity check (`libpthread.a` present in `share/wasi-sysroot/lib/wasm32-wasip1-threads/`)
passes cleanly against the CI action's wasi-sdk 33 install.

## Open Questions

1. **`LITERT_SRC` bootstrap.** Should the fold add a
   `scripts/bootstrap-litert-src.sh` (git-clone LiteRT to a
   configurable path, default `$HOME/git/LiteRT`) so a fresh cognition
   checkout can produce a litert component with zero out-of-tree
   prereqs? Or keep the current human-driven `git clone` step
   documented in a README? ExecuTorch peer leaves it human-driven.

2. **CI cost budget.** Adding a full-litert-wasi-sdk build to every PR
   adds ~14 min cold / ~4 min warm to CI wall-clock. Alternative:
   bench job only runs on `main` push or when a `litert-*` label is
   present on the PR. ExecuTorch peer runs on every PR (accepted
   cost).

3. **wasm-tools / wac-cli version drift.** litert-wasm's justfile
   assumes wasm-tools ≥1.254 (Phase 5.1 XNNPACK fp16 opcode gate) and
   wac-cli 0.10.x. Cognition CI pins wac-cli 0.10.1 and wasm-tools
   from taiki-e/install-action (unpinned, latest). If a wasm-tools
   regression flips the fp16 opcode rejection off, the composed
   artifact silently validates with a wasmtime-47-incompatible
   opcode. Add an explicit wasm-tools version pin to cognition CI on
   fold.

4. **Rename `LITERT_WASI_SDK_BUILD_DIR` in-flight.** Peer compose
   scripts currently read the old name. Fold-time rename to
   `LITERT_WASI_BUILD_DIR` breaks any in-flight branch that references
   the old name; alternative is to keep the old name and just retire
   it slowly. Recommend the rename — one-time churn.

## Ordered Integration Checklist

1. **Relocate build entry points.** Move `scripts/build-wasi-sdk.sh`,
   `scripts/build-tflite-c.sh`, `cmake/wasi-sdk-toolchain.cmake`,
   `cmake/wasi-sdk-toolchain-threads.cmake`, `patches/0001-*.patch`
   through `0010-*.patch`, `patches/README.md` under cognition,
   renaming to `scripts/build-litert-wasi-sdk.sh` and
   `scripts/build-litert-tflite-c.sh`. Path-only change; patch bodies
   unchanged.

2. **Add `WASI_SDK_PREFIX` alias to CI.** In each job that currently
   runs `install-wasi-sdk`, add `echo "WASI_SDK_PREFIX=$WASI_SDK_DIR" >> $GITHUB_ENV`
   after the install step so litert build scripts pick it up without
   rename.

3. **Add `build-litert-wasi-sdk` CI job** (linux only) that runs
   `scripts/build-litert-wasi-sdk.sh --with-xnnpack`, caches
   `$LITERT_SRC/cmake_build_wasi_sdk/` keyed on LiteRT HEAD + patch
   digest, uploads the four `.a` archives as an artifact.

4. **Rename `LITERT_WASI_SDK_BUILD_DIR` → `LITERT_WASI_BUILD_DIR`**
   in cognition's `compose-wasi-nn-litert-static-*.sh` scripts and
   `crates/litert-runtime-component/build.rs`. Retire
   `LITERT_WASM_ROOT` — the crate lives in-workspace, no path
   redirect needed.

5. **Extend `build-wasm` + wit-check CI jobs** to include the three
   litert cargo-component targets (`-p wasi-nn-litert-component -p
   inference-provider-litert -p litert-runtime-component`) with a
   `needs: build-litert-wasi-sdk` gate so the `.a` set is downloaded
   as an artifact into the expected `LITERT_WASI_BUILD_DIR` before
   `cargo component build -p litert-runtime-component` fires.
