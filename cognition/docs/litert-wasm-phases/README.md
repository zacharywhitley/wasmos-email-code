# litert-wasm phase history

Phase-by-phase development record of the LiteRT inference-target
integration, folded into cognition on 2026-08-23 from the peer
`~/git/litert-wasm/` repository (see `PHASE_5_5A_FINDINGS.md`
through `PHASE_5_5C_FINDINGS.md` for the fold plan itself).

Historical scope only — for current-state documentation, use:

- **Runtime crates** — `crates/litert-runtime-native/` (native FFI shim),
  `crates/litert-runtime-component/` (wasm-side component),
  `crates/litert-native-host/` (wasmtime embedder),
  `crates/wasi-nn-litert-component/` (wasi:nn Layer-2 satisfier),
  `crates/inference-provider-litert/` (tegmentum:ai Layer-2 provider),
  `crates/litert-bench-native/` and
  `crates/wasi-nn-litert-mobilenet-smoke/` (bench harnesses).
- **Patches** — `patches/litert/` (10-patch series applied at
  build-time only; upstream LiteRT tree stays clean between builds).
- **CMake toolchains** — `cmake/litert/wasi-sdk-toolchain.cmake` and
  `wasi-sdk-toolchain-threads.cmake`.
- **Build scripts** — `scripts/build-litert-tflite-c.sh` (native),
  `scripts/build-litert-wasi-sdk.sh` (wasi-sdk static archives).
- **Bench line contract** — MobileNetV2 1.0 224 float on the standard
  fixture must emit `argmax=795 argmax_value=0.3838` on every leg;
  divergence from those exact bytes means tensor plumbing broke.

## Files

Ordered by phase number.

- `PHASE_1_FINDINGS.md` — Discovery + WIT skeleton.
- `PHASE_2_FINDINGS.md` — bindgen + `litert-runtime-native` + first
  bench harness attempt (no numbers).
- `PHASE_2_5B_FINDINGS.md` — CMake path fix for LiteRT layout; first
  MobileNetV2 CPU + XNNPACK numbers. **Bench line: `argmax=795
  argmax_value=0.3838`.**
- `PHASE_3_FINDINGS.md` — First wasi-sdk build attempt (blockers
  documented).
- `PHASE_3B_FINDINGS.md` — Patches 0001-0009 land: wasi-sdk build of
  the base runtime + XNNPACK static archives compiles clean.
- `PHASE_3C_FINDINGS.md` — Threaded-arm toolchain
  (`wasm32-wasip1-threads`) + patch 0010 for real-pthreads pthreadpool.
- `PHASE_4_FINDINGS.md` — Native embedder path lands
  (`litert-native-host` satisfies `host:litert-runtime`).
- `PHASE_4_5_FINDINGS.md` — Wasm-side static-link pattern
  (`litert-runtime-component` archives-in-cdylib).
- `PHASE_5_1_FINDINGS.md` — XNNPACK fp16 opcode gate (strip `-mfp16`,
  filter fp16-native microkernels) — makes composed component pass
  wasmtime 47 validation.
- `PHASE_5_2_FINDINGS.md` — Threaded target end-to-end blocker
  (wasm-tools 1.254 lacks a wasi-thread-spawn → component adapter).
- `PHASE_5_3_FINDINGS.md` — Wasmtime AOT compile bench.
- `PHASE_5_4A_FINDINGS.md` — WebGPU delegate discovery (Linux/Windows
  prebuilts only; no Mac `.dylib`).
- `PHASE_5_4B_FINDINGS.md` — Layer-2 satisfier variant-agnostic
  seam (`LITERT_DELEGATE` env override).
- `PHASE_5_4C_FINDINGS.md` — WebGPU pathway framing (executorch-wasm
  reference).
- `PHASE_5_5A_FINDINGS.md` — Fold layout mapping
  (litert-wasm → cognition target paths).
- `PHASE_5_5B_FINDINGS.md` — Build-system integration for the fold
  (env contract, CI job graph, wasm-tools pin).
- `PHASE_5_5C_FINDINGS.md` — WIT + component-surface wiring for
  the fold.
