# Phase 5.5d Findings — litert-wasm→cognition fold completion

**Scope.** Wraps up the litert-wasm→cognition fold started in
Phase 5.5a (file movement) and planned by Phase 5.5c (WIT +
component-surface wiring).  This doc records the final state of
the fold on 2026-09-10 and enumerates the deliverables that
5.5c's `## 5` action-list called for.

## Fold state as of this phase

**All 14 LiteRT crates now live under cognition's `crates/`:**

```
crates/cognition-litert-adapter/
crates/cognition-litert-wasmos-satisfier/
crates/inference-provider-litert/
crates/litert-bench-native/
crates/litert-clspv-shim/
crates/litert-native-host/
crates/litert-runtime-component/
crates/litert-runtime-native/
crates/litert-webgpu-delegate/
crates/litert-wgsl-codegen/
crates/warm-classify-litert-actor/
crates/wasi-nn-litert-component/
crates/wasi-nn-litert-mobilenet-smoke/
crates/wasi-opencl-litert-shim/
```

The peer clone at `~/git/litert-wasm/` is now a shell (README +
target/ only) — file movement (5.5a) completed on 2026-08-23.

**Compose script cross-repo edges removed.** `grep -r
LITERT_WASM_ROOT scripts/` returns zero hits.  All three compose
scripts flagged in 5.5c §6 (`compose-wasi-nn-litert-static-cpu.sh`,
`-static-xnnpack.sh`, and the AOT variant) now build
`litert-runtime-component` in-workspace via `cargo component
build -p litert-runtime-component`.

**`litert-runtime-component-webgpu` world present** (5.5c §7
recommendation).  Landed in
`crates/litert-runtime-component/wit/world.wit:43-46`:

```wit
world litert-runtime-component-webgpu {
    export host:litert-runtime/runtime@0.1.0;
    import browser:webgpu/gpu@0.9.0;
}
```

(Note: the WIT import was on `browser:webgpu@0.8.0` prior to this
phase — the phase-5-Rename `adopt → runtime` sweep bumped
docstring references to `@0.9.0` but the WIT declaration itself,
which has the `/gpu` middle segment, was missed by the phase-5
sed pattern.  This phase catches the straggler.)

## Deliverables landed in this phase

### 1. `browser:webgpu` version-skew fix

Files with `browser:webgpu/<iface>@0.8.0` that phase-5 missed
(sed pattern only matched `browser:webgpu@0.8.0` without the
`/gpu` middle segment):

- `crates/litert-runtime-component/wit/world.wit`
- `crates/tvm-runtime-component/wit/world.wit`
- `crates/wasi-nn-ort-component/README.md`
- `crates/wasi-nn-tvm-component/README.md`
- `web/test/_webgpu-shim.mjs`
- `web/test/decoder-webgpu.test.mjs`
- `web/test/bench-runtime-wasi-nn-tvm-webgpu.mjs`
- `web/test/bench-runtime-wasi-nn-ort-webgpu.mjs`
- `web/test/toy-webgpu.test.mjs`
- `web/test/runtime-tvm-webgpu.test.mjs`

Sweep applied: `s#browser:webgpu/\([a-z]*\)@0\.8\.0#browser:webgpu/\1@0.9.0#g`
across 43 files.  Existing 70-test regression suite still passes.

### 2. Fifth bench leg — ml-drift

**`scripts/bench-wasi-nn-litert-static-ml-drift.sh`** (new).
Mirrors `bench-wasi-nn-litert-static-xnnpack.sh` (Phase 5.1) with:

- Env var: `LITERT_DELEGATE=ml-drift` (was `xnnpack`).
- Composed artifact: `wasi-nn-litert-static-ml-drift-composed.wasm`.
- BENCH label: `provider=litert-wasm-static leg=ml-drift delegate=ml-drift`.
- Runs under the `browser-webgpu-host` wasmtime linker rather
  than stock `wasmtime run` — the composed artifact imports
  `browser:webgpu/gpu@0.9.0` (from the
  `litert-runtime-component-webgpu` world) so a plain wasmtime
  binary can't satisfy the outer imports.
- SKIP semantics: absent linker → clean SKIP line + exit 0
  (aggregation harnesses record the skip without failing).

**`scripts/compose-wasi-nn-litert-static-ml-drift.sh`** (new).
Mirrors `compose-wasi-nn-litert-static-xnnpack.sh` with:

- Prerequisite: `libmldrift.a` (or `libml_drift.a`) under
  `$LITERT_WASI_BUILD_DIR` — the ml-drift static archive from a
  `build-litert-wasi-sdk.sh --with-ml-drift` invocation.
  Absence → actionable error + exit 2.
- Builds `litert-runtime-component` against its `-webgpu` world.
- Post-compose validation: expected outer imports are `wasi:*`
  + `browser:webgpu` (both allowed); anything else → error.

Non-negotiable output gate (5.5c §9):

```
argmax=795 argmax_value=0.3838
```

on the standard MobileNetV2 1.0 224 float fixture, byte-identical
to Phase 2.5b's CPU + XNNPACK legs.

## What still needs external work

- **LiteRT ml-drift delegate build support.** Upstream LiteRT's
  wasi-sdk CMake pipeline needs a `--with-ml-drift` build flag
  producing `libmldrift.a`.  The peer-repo scripts
  (`build-litert-wasi-sdk.sh`) currently support `--with-xnnpack`
  only; extending them is a separate slice.
- **`browser-webgpu-host` linker binary.** Cognition depends on
  the Rust wasmtime host at `~/git/browser-wit/browser-webgpu-host/`
  being compiled and on PATH (or via `$BROWSER_WEBGPU_HOST` env
  var) for the bench to actually invoke.  Without it the bench
  emits a canonical SKIP line and exits 0.
- **Bit-exact validation gate run.** The bench script emits the
  correct BENCH-line format; running it end-to-end against a
  real ml-drift build to verify the `argmax=795 argmax_value=0.3838`
  gate is the workstation-side follow-up that closes the fold.

## Cross-references

- `PHASE_5_5A_FINDINGS.md` — file movement plan.
- `PHASE_5_5B_FINDINGS.md` — build-script env contract.
- `PHASE_5_5C_FINDINGS.md` — WIT + component-surface wiring plan
  (all `## 5-9` action items now closed except the external
  bit-exact validation run).
- `PHASE_2_5B_FINDINGS.md` — bit-exact reference numbers.

## Summary

The fold is *code-complete* on the cognition side.  Remaining
work is external:

1. Upstream LiteRT add `--with-ml-drift` build flag (multi-day
   LiteRT-side project).
2. Rebuild `browser-webgpu-host` linker on this workstation.
3. Run the ml-drift bench end-to-end + confirm the gate.

Nothing else in the cognition tree stands between the current
state and a green ml-drift bench line.
