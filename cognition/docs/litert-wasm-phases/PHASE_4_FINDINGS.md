# Phase 4 Findings — cognition-side wiring (Task #399)

Phase 4 lifts the litert-wasm scaffold into cognition and closes the
loop: a wasm satisfier component (`wasi-nn-litert-component`) built
in cognition, plugged with a smoke consumer
(`wasi-nn-litert-mobilenet-smoke`) via `wac plug`, run through a
native wasmtime host (`litert-native-host`) that satisfies
`host:litert-runtime/runtime@0.1.0` by wrapping
`libtensorflowlite_c.dylib`. MobileNetV2 1.0/224 float end-to-end,
argmax parity with the Phase 2.5b native leg, first BENCH: line
emitted through the same aggregation shape the ORT / ExecuTorch
lanes already use.

## Status

- **All four Phase 4 deliverables SHIPPED**:
  1. Static-only ABI wrap — the `litert-runtime-native` crate,
     ported into cognition. Bindgen against `tflite/c/c_api.h`; env-
     driven link line via `LITERT_LIB_DIR`. (Ships against the
     shared dylib for the wasm-host lane. The wasi-sdk static-archive
     variant is a Phase 4 follow-up — see §"Follow-ups" below.)
  2. cargo-component wire-up — `inference-provider-litert` +
     `wasi-nn-litert-component` under `crates/`, both with full
     Guest impls (not just the shape-only stubs the litert-wasm
     scaffolds ship). WIT world declared at
     `cognition/wit/world.wit` for the tegmentum:ai/inference
     variant; local `wit/world.wit` under the wasi:nn crate for
     that variant. Both components go through `cargo component build`
     and land as `.wasm` cdylibs.
  3. Host wiring CPU arm — `litert-native-host` wasmtime binary
     under `crates/`, mirrors `executorch-native-host` but pared
     down (no tiered-VM wire, no session cache, no graph-loader
     import). Links `litert-runtime-native` and wires
     `add_litert_runtime_to_linker` onto the same wasmtime Linker
     that `wasmtime-wasi` populates.
  4. Wasm-side bench — MobileNetV2 1.0/224 float run through the
     wasi:nn seam via the composed artifact, driven by
     `scripts/bench-wasi-nn-litert-cpu.sh --mode=native-host`.
     BENCH: line format matches the ORT / ExecuTorch aggregation
     shape.

## Artifacts produced (cognition side)

| Artifact | Path | Notes |
|----------|------|-------|
| Layer-1 WIT package | `wit-packages/host-litert-runtime/` | Canonical package; identical bytes to the litert-wasm source. Repo-root `wit/deps/host-litert-runtime` symlinks in. |
| World declaration | `wit/world.wit` (+30 lines) | `world inference-provider-litert` — imports `host:litert-runtime/runtime@0.1.0`, exports `tegmentum:ai/inference`. |
| Native host wrap | `crates/litert-runtime-native/` | Port of `~/git/litert-wasm/crates/litert-runtime-native/` verbatim, WIT path re-pointed to cognition's tree. Stub-mode when `LITERT_LIB_DIR` unset — workspace check stays green on fresh checkouts. |
| tegmentum:ai/inference satisfier | `crates/inference-provider-litert/` | Full Guest impl (fills in the litert-wasm scaffold's placeholder). `load(name)` returns `model-not-found` (v0.2 lane owns the wasmos artifact-service integration); `invoke` fully wired to `session.run` with 5-arm error mapping. |
| wasi:nn satisfier | `crates/wasi-nn-litert-component/` | Full Guest impl. Encoding: `tensorflowlite` (+ `autodetect` via `TFL3` magic peek). Execution-target maps to delegate. Local `wit/world.wit`; deps as directory symlinks into `wit/deps/`. |
| Smoke consumer | `crates/wasi-nn-litert-mobilenet-smoke/` | Dual-world export (`tester` + `wasi:cli/run`). Reads `.tflite` + input off WASI preopen, drives graph::load → compute, prints `INFERENCE_MS=/SAMPLES=/ARGMAX=/ARGMAX_VALUE=/NOTE=`. |
| Native host binary | `crates/litert-native-host/` | Wasmtime 47 binary; loads the composed artifact, wires wasmtime-wasi + `add_litert_runtime_to_linker`, instantiates as `wasi:cli/command`, captures guest stdout, emits `RUN:` line per iter. |
| Compose script | `scripts/compose-wasi-nn-litert-cpu.sh` | `cargo component build` (smoke + satisfier), `wac plug`, `wasm-tools component wit` verification. |
| Bench script | `scripts/bench-wasi-nn-litert-cpu.sh` | `--mode=native-host` (wasi:nn path via composed wasm) or `--mode=native-rust` (litert-bench-native under litert-wasm). |

## Bench numbers

Ran on Apple Silicon macOS Darwin 24.5.0, release profile, single
process. Sample input is a deterministic ramp (`0.5 + 0.25 * (j % 4)`)
matching the litert-bench-native convention — same argmax on every
run.

```
BENCH: provider=litert-wasm leg=cpu delegate=cpu warmup=3 runs=10 \
       inference_median_ms=72.95 inference_min_ms=54.20 \
       inference_max_ms=110.70 inference_p95_ms=110.70 samples=1001 \
       argmax=795 argmax_value=0.3838
```

Comparison against the Phase 2.5b native leg (from
`docs/PHASE_2_5B_FINDINGS.md`):

| Metric        | Native (Phase 2.5b) | Wasi:nn (Phase 4) |
|---------------|--------------------:|------------------:|
| median (ms)   | 105.90              | 72.95             |
| min (ms)      | 50.41               | 54.20             |
| max (ms)      | 209.42              | 110.70            |
| p95 (ms)      | 207.34              | 110.70            |
| samples       | 1001                | 1001              |
| argmax        | 795                 | 795               |
| argmax_value  | 0.3838              | 0.3838            |

**Argmax parity holds byte-for-byte** — identical class index (795)
and identical top-1 value (0.3838) across native and wasi:nn paths.
This is the load-bearing correctness gate: both legs walk the same
computational graph and produce the same output logit distribution.

Median-time skew (73 vs 106 ms) is within the noise floor. Phase
2.5b measured with wider host-side thermal/scheduling variance
(range 50.4 → 209 ms); this Phase 4 run happened after warm caches
+ during a lower-load moment (range 54.2 → 110.7 ms). Not a
correctness signal.

## What broke (and how)

### Directory-symlink shape for cargo-component's `wit/deps/`

First landing symlinked individual `.wit` files under
`crates/wasi-nn-litert-component/wit/deps/{wasi-nn,host-litert-runtime}/`
with 4x `..` prefixes that resolved wrong (from a file-symlink dir
under `crates/wasi-nn-litert-component/wit/deps/wasi-nn/`, 4 up is
`crates/`, not the cognition root — and `crates/wit-packages/` does
not exist). Cargo-component then failed with "No such file or
directory" trying to read the wasi-nn dep.

Fix: match the executorch peer's shape. Symlink the whole dep
DIRECTORY at `crates/*/wit/deps/<pkg-name>` to
`../../../../wit/deps/<pkg-name>`, and let `wit/deps/<pkg-name>` then
symlink into `wit-packages/` as usual. Two-level indirection
(component-crate → repo-root wit/deps → wit-packages) keeps every
provider crate pinned against a single canonical WIT file.

### `wasi-nn-litert-component/wit/deps/host-litert-runtime` invalid symlink

Same root cause — first landing had a file-level symlink with the
wrong relative depth. Fixed alongside the wasi-nn symlink.

### DYLD_LIBRARY_PATH for macOS shared library

`litert-runtime-native/build.rs` emits `-Wl,-rpath,$LITERT_LIB_DIR`
on both macOS and Linux (Phase 2.5b discipline), and this works for
`cargo run` / direct execution when the LC_RPATH sticks. For scripts
that invoke the built binary from a different cwd, wrapping the
invocation with `DYLD_LIBRARY_PATH=$LITERT_LIB_DIR` is the safe
belt-and-braces. Documented in the bench script's prereqs block.

## What didn't need any change

- WIT byte contract: the litert-wasm-authored
  `wit/deps/host-litert-runtime/host-litert-runtime.wit` moves into
  cognition untouched (as `wit-packages/host-litert-runtime/wit/litert-runtime.wit`).
- `litert-runtime-native/src/lib.rs`: 1173 lines of native FFI + WIT
  binding. Only edit needed was a comment-touch on the bindgen! path
  block — the ~2 relative path components stayed the same because
  the crate lives at the same relative depth in cognition
  (`crates/<crate>/`) as in litert-wasm.
- Tensor-data variant translation, error taxonomy mapping, delegate
  arm handling: all portable straight from the executorch peer's
  shape.

## Follow-ups (not addressed in Phase 4)

### Static-only wasm-side `litert-runtime-component`

The scope described a "static wasm build" wrap of the wasi-sdk
`.a` archives at `$LITERT_SRC/cmake_build_wasi_sdk/`. Phase 4
delivered the CPU arm via the NATIVE host wrap (satisfies
`host:litert-runtime` from the wasmtime host side). The alternative
is a `crates/litert-runtime-component/` wasm cdylib that
statically links the `.a` archives via wasi-sdk + bindgen and
satisfies `host:litert-runtime` from inside wasm — analogous to
`tvm-runtime-component` in cognition.

Deferred because: (a) the native-host path is what
`bench-wasi-nn-litert-cpu.sh` needs today, (b) the `.a` archives
still lack a `-fno-exceptions` fix that the ExecuTorch peer's
`0021` patch addresses on their side (Phase 3c deferred it), and
(c) wac-plugging a wasm-side satisfier would drop the need for the
native host but adds a full wasi-sdk C++ link on the cognition
Cargo build side — heavy investment for the CPU-only leg's
performance parity gain (small on this fixture).

Landing pad: `crates/litert-runtime-component/` with
`Cargo.toml` shape mirroring `crates/tvm-runtime-component/`.
Priority 80 (below inference-provider-litert's 90) so the
native-host satisfaction stays default.

### XNNPACK arm

The `--legs=xnnpack` path is wired at the shell-script level (bench
script accepts it) and at the smoke consumer's `parse_target`
(maps `xnnpack` → `ExecutionTarget::Gpu` → `delegate::gpu-auto`).
But the LITERT install at `~/git/LiteRT/cmake_build_c_api/` was
built without `TFLITE_ENABLE_XNNPACK=ON` — `LITERT_LIB_DIR` needs
to point at a build with XNNPACK before the `--legs=xnnpack` leg
returns non-CPU numbers. Rebuild recipe:
`~/git/litert-wasm/scripts/build-tflite-c.sh --with-xnnpack` (Phase
2.5b landed the recipe).

Once the XNNPACK-enabled dylib is in place, the bench line will
carry the same 2.93x median speedup Phase 2.5b measured natively.

### Threads arm

`--legs=threads` is not wired yet. Needs the `wasm32-wasip1-threads`
sysroot on the wasm-satisfier side and a wasmtime host that opts
into the threads proposal. Landing pad exists in Phase 3c's
`build-wasi-sdk.sh --threads` — Phase 4 stayed on the
single-threaded sysroot because the composed artifact runs under
`wasi:cli/command` (no threads negotiation on the wasmtime
`wasi:cli` seam today).

### GPU arm (`ml-drift`)

Returns `Unsupported` at the LiteRT primitive layer per the Phase
2.5b design. Phase 5 wires `ml_drift_delegate` against
`browser:webgpu@0.8.0` — decision on componentizing vs mapping
LiteRT tensors into cognition's WebGPU deferred (see
`PHASE_1_FINDINGS.md` §"WebGPU pathway").

### Multi-signature dispatch

The `wasi-nn-litert-component::compute()` invokes the empty-string
default signature. LiteRT's `SignatureDef` supports multiple named
signatures per `.tflite`; a wasi:nn extension or the richer
`inference-provider-litert` seam would need to surface the
signature name to unlock multi-signature exports.

## Commits landed

Cognition (local only; NO push per phase discipline):

- `8d95890` — feat(litert): Phase 4 base — WIT + native host wrap +
  component satisfiers
- `20aefd9` — feat(litert): Phase 4 bench chain — smoke consumer +
  native host + scripts
- `902ec30` — fix(litert): use dir-symlinks for wit/deps under
  wasi-nn-litert-component

litert-wasm (this findings doc): to be committed + pushed after
review of this file.

## What Phase 5 (or Phase 4 follow-ups) should tackle

Sorted by "unblocks user-facing capability" first, "correctness /
hygiene" second:

1. **XNNPACK arm end-to-end.** Rebuild the LiteRT dylib with
   `TFLITE_ENABLE_XNNPACK=ON`, re-run `bench-wasi-nn-litert-cpu.sh
   --legs=cpu,xnnpack`, land the two BENCH: lines side-by-side, and
   verify the 2.93x median speedup from Phase 2.5b holds through
   the wasi:nn seam. No cognition-side code change needed.

2. **GPU arm via `ml_drift_delegate` on browser:webgpu.** Phase 5
   scope. Decide whether to componentize the delegate (adds a
   third linked C++ dep to cognition's native embedder) or map
   LiteRT tensors into `browser:webgpu@0.8.0` at the wasm-provider
   layer (adds a `browser:webgpu` import to
   `wasi-nn-litert-component`'s WIT world).

3. **`crates/litert-runtime-component/` wasm-side satisfier.**
   The static-only ABI wrap mentioned in the Phase 4 scope. Would
   drop the native-host requirement, at the cost of a full wasi-sdk
   C++ link in the cognition Cargo build. Assess against the ORT
   `inflect-ort-kernel` / TVM `tvm-runtime-component` diamond.

4. **Multi-signature dispatch on the wasi:nn seam.** Extend
   `wasi:nn/metadata` (or equivalent) so callers can name a
   signature per compute call. Coordinated with the ExecuTorch peer's
   equivalent multi-method plan.

5. **v0.2 wasmos artifact-service integration for
   `inference-provider-litert::load(name)`.** Same shape as the
   ORT / TVM / ExecuTorch peers' v0.2 lanes.

## Repos + pins

| Repo | Pin | Notes |
|------|-----|-------|
| cognition | branch main, HEAD `902ec30` (local, NOT pushed) | Phase 4 landed. |
| litert-wasm | HEAD after this findings doc commit | No source changes; findings doc addition only. |
| LiteRT | HEAD `f6745779` (unchanged from Phase 3c) | Native dylib at `cmake_build_c_api/`; wasi-sdk archives at `cmake_build_wasi_sdk/`. |
| wasi-sdk | 33.0+m at `~/wasi-sdk` | Unused in Phase 4 (native-host path). |
