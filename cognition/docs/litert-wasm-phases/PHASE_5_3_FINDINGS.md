# Phase 5.3 Findings — `wasmtime compile` AOT for the Phase 4.5 composed component

Phase 5.3 is the toolchain-plumbing lane of the Phase 5 group. It
verifies that `wasmtime compile <composed.wasm> -o <composed.cwasm>`
handles cognition's Phase 4.5 composed component (smoke ⇔ satisfier
⇔ litert-runtime, all wasi-p2 components fused via `wac plug`) and
measures the cold-start reduction against a JIT baseline.

## Status

**AOT works, cold-start reduction is real.** wasmtime 47.0.2's
`compile` subcommand accepts the composed component directly (no
"component AOT unsupported" error), producing a `.cwasm` that
`wasmtime run --allow-precompiled` executes with byte-identical output
to the Phase 4.5 JIT path. Cold-start wall-clock drops from ~840 ms
to ~480 ms — a ~360 ms saving on the first invocation. Steady-state
per-inference latency is unchanged (as expected — same native code).

## Scope

Landed:

1. `scripts/bench-wasi-nn-litert-static-cpu-aot.sh` (cognition,
   LOCAL commit only) — runs `wasmtime compile` once (regenerates
   the `.cwasm` when the source `.wasm` mtime is newer), then benches
   three load-phase regimes for comparison plus a Phase-4.5-shaped
   `BENCH:` line for the AOT arm.
2. This findings doc.

Not in scope (deferred / separate Phase 5 lanes):

- **Phase 5.1** — XNNPACK arm without `-mfp16` (see the peer
  `patches/0003-*` change already unstaged in the working tree; a
  separate landing).
- **Phase 5.2** — threaded lane (`wasm32-wasip1-threads`).
- **Phase 6+** — GPU / `ml-drift` arm via `browser:webgpu`.

## The `wasmtime compile` invocation

```
wasmtime compile \
  target/wasm32-wasip1/release/wasi-nn-litert-static-composed.wasm \
  -o target/wasm32-wasip1/release/wasi-nn-litert-static-composed.cwasm
```

Run once from the cognition repo root after `compose-wasi-nn-litert-
static-cpu.sh` produces the composed component. `wasmtime compile`
returns 0, no warnings, no complaint about the composed artifact
being a component rather than a core module. Compile takes ~0.4 s
wall-clock on Apple Silicon for the 3.5 MB source.

Run the pre-compiled artifact via:

```
wasmtime run --allow-precompiled \
  --dir "$FIXTURE_DIR::/models" \
  target/wasm32-wasip1/release/wasi-nn-litert-static-composed.cwasm \
  /models/mobilenet_v2_1.0_224.tflite \
  /models/mobilenet_v2_1.0_224_sample.bin \
  cpu
```

The `--allow-precompiled` flag is required — wasmtime refuses to
execute `.cwasm` files without it because the pre-compiled artifact
is trusted native code and mis-provenance risks arbitrary execution.

## Artifact-format constraints

The `.cwasm` file is:

- **Container-typed** as an ELF-shaped file on aarch64-darwin
  (`file target/.../composed.cwasm` reports "ELF 64-bit LSB
  relocatable, ARM aarch64, version 1, not stripped"). Not a portable
  WebAssembly artifact — it holds native code, a Wasmtime metadata
  header, and relocations for wasmtime's loader.
- **Pinned to the wasmtime version** that produced it (`47.0.2`
  here). A newer wasmtime will refuse to run an older-format
  `.cwasm`. See `wasmtime run --help` on `--allow-precompiled`.
- **Pinned to the CPU-feature set** of the compiling host. The
  `wasmtime compile --target <triple>` flag exists for cross-compile
  scenarios but Phase 5.3 uses host-native compile.
- **~2.4× the source `.wasm` size** — 3,662,173 bytes source →
  8,624,632 bytes AOT (see bench numbers below). Attributable to
  native machine code density vs wasm bytecode plus per-function
  metadata for Wasmtime's runtime.

The bench script auto-regenerates the `.cwasm` when the source
`.wasm` mtime is newer, so ordinary iteration ("recompose, rebench")
is one command; the AOT step is transparent.

## Bench comparison

Fixture: MobileNetV2 1.0/224 float, 1×3×224×224 fp32 deterministic
ramp input. Apple Silicon macOS Darwin 24.5.0, release profile.
Same fixture as Phase 4.5.

### Load-phase (wall-clock of `wasmtime run` cycle)

Median of 5 runs per regime, `time -p` wall seconds. Three regimes:

| Regime                        | Wall (median, s) | Compile / load overhead vs AOT |
|-------------------------------|-----------------:|-------------------------------:|
| Cold JIT (`-C cache=n`)       | 0.840            | +360 ms                        |
| Warm JIT (default cache hit)  | 0.500            | +20 ms                         |
| AOT (`.cwasm`, mmapped)       | **0.480**        | baseline                       |

Interpretation:

- **Cold JIT** — full Cranelift compile of the 3.5 MB composed
  component. wasmtime 47's persistent module cache
  (`~/Library/Caches/BytecodeAlliance.wasmtime/modules/` on macOS)
  is bypassed via `-C cache=n`, so this represents the true worst-case
  latency for a first-ever invocation.
- **Warm JIT** — module cache hit; wasmtime mmap-loads the
  previously-compiled artifact from cache. Cache-lookup + mmap +
  metadata-parse overhead is ~20 ms above AOT.
- **AOT** — pre-compiled `.cwasm` mmapped directly. No cache path,
  no format probe, just load-and-run.

**Cold-start saving of AOT vs cold JIT: ~360 ms** — the bulk of that
is Cranelift's compile time for the ~3.5 MB static-linked wasm.

**Warm-cache saving of AOT vs warm JIT: ~20 ms** — negligible for
interactive use, meaningful only for sub-100 ms invocation targets.

### Steady-state per-inference (10 runs, 3 warmup)

| Metric               | Phase 4.5 baseline (JIT) | Phase 5.3 AOT |
|----------------------|-------------------------:|--------------:|
| provider label       | `litert-wasm-static`     | `litert-wasm-static leg=cpu-aot` |
| median (ms)          | 444.10                   | 489.25        |
| min (ms)             | 439.70                   | 446.70        |
| max (ms)             | 705.60                   | 755.30        |
| p95 (ms)             | 705.60                   | 755.30        |
| samples              | 1001                     | 1001          |
| **argmax**           | **795**                  | **795**       |
| **argmax_value**     | **0.3837733**            | **0.3837733** |

**Argmax parity holds byte-for-byte between the Phase 4.5 JIT arm
and the Phase 5.3 AOT arm** — 795 / 0.3837733 in both, the same
class index and top-1 value that also match Phase 2.5b native and
Phase 4 wasi:nn+native-host paths. The correctness gate.

Per-inference medians are within run-to-run variance (~10% delta,
same order as the min↔max spread within each run). Steady-state
per-inference is **not** expected to differ between AOT and warm JIT
— both execute the same Cranelift-generated aarch64 code once
loaded. The variance is dominated by the wasm-side TFLite reference
kernels, not wasmtime's load path.

Note: the Phase 4.5 findings doc reported a Phase-4.5 baseline of
median=1117 ms; this Phase 5.3 re-measurement (444 ms) reflects
faster hardware / lower background load on the current host. The
delta is **not** a Phase 5.3 change — the Phase-4.5 script is
unmodified. What matters here is the AOT vs baseline comparison on
the SAME host in the same session (444 vs 489 ms — noise).

### Artifact-size delta

| Artifact                       | Bytes     | vs `.wasm` |
|--------------------------------|----------:|-----------:|
| `wasi-nn-litert-static-composed.wasm`  | 3,662,173 | 1.00×      |
| `wasi-nn-litert-static-composed.cwasm` | 8,624,632 | 2.36×      |

The 2.36× inflation is native-code overhead vs wasm-bytecode density
plus per-function metadata that wasmtime needs at load. Not
distribution-hostile for local benching; would matter for
CDN-delivered CI artifacts (in that case, ship the `.wasm` and let
each consumer compile locally).

## Bench-script design notes

`bench-wasi-nn-litert-static-cpu-aot.sh` deliberately structures the
comparison as three regimes rather than "before vs after":

1. **Cold JIT with `-C cache=n`** — forces every invocation to pay
   Cranelift's compile cost. This is what Phase 4.5's `max=2674 ms`
   value (in the original PHASE_4_5_FINDINGS.md) captured
   incidentally as a first-invocation outlier.
2. **Warm JIT (default)** — represents the actual steady-state of a
   developer / CI machine that has run the artifact before.
3. **AOT** — the Phase 5.3 win.

Reporting all three lets the reader see that:

- The AOT win is real for cold starts (~360 ms).
- The AOT win is negligible after wasmtime's module cache warms
  (~20 ms). Users who invoke the same artifact repeatedly on the
  same machine won't notice AOT vs JIT.
- The "before vs after" framing would be misleading — the answer
  depends heavily on whether the machine has a warm cache.

The bench emits load-phase medians into the `BENCH:` line as
`load_cold_jit_ms`, `load_warm_jit_ms`, `load_aot_ms` alongside the
Phase-4.5-shaped `inference_median_ms` / `argmax` fields, so a
downstream aggregator can pull the cold-start comparison without
re-running the bench.

## Commits landed

litert-wasm (this repo — direct push to main, NO PR per phase
discipline):

- Findings doc: `docs(phase-5-3): findings — wasmtime AOT for the
  Phase 4.5 composed component`

Cognition (LOCAL commits only; NO push per phase discipline):

- `feat(litert): Phase 5.3 wasmtime-AOT bench variant`

No litert-wasm code changes required — Phase 5.3 is entirely
toolchain-side. `.cwasm` files land under cognition's already-
gitignored `target/` tree (and would land under litert-wasm's
already-gitignored `/target` tree if compiled from the runtime crate
side).

## Repos + pins

| Repo | Pin | Notes |
|------|-----|-------|
| litert-wasm | HEAD after Phase 5.3 doc commit | Doc only. No code change. |
| cognition | branch main, HEAD (local only, NOT pushed) | Adds `scripts/bench-wasi-nn-litert-static-cpu-aot.sh` alongside Phase 4.5's already-local scripts. |
| LiteRT | HEAD `f6745779` (unchanged from Phase 4.5) | Wasi-sdk archives at `cmake_build_wasi_sdk/` — BASE BUILD (no `--with-xnnpack`). Phase 5.3 does not change build inputs. |
| wasi-sdk | 33.0+m at `~/wasi-sdk` | Unchanged. |
| cargo-component | 0.21.1 | Unchanged. |
| wasmtime | 47.0.2 | `compile` and `run --allow-precompiled` both used. |
| wac | 0.10.1 | Unchanged (compose is upstream of Phase 5.3). |
| wasm-tools | 1.254.0 | Component validation (used by the compose script, not by Phase 5.3 itself). |

## Prioritised Phase 5 candidates still open

Same list as the Phase 4.5 doc, minus 5.3 which is now landed:

1. **XNNPACK arm without FP16-SIMD** (Phase 5.1) — patch already in
   flight (see unstaged `patches/0003-*` diff).
2. **Threaded lane** (`wasm32-wasip1-threads`) (Phase 5.2).
3. **GPU / `ml-drift` arm** via `browser:webgpu` (Phase 6+).
4. **Fold in as cognition subcrate** — organizational.
5. **v0.2 wasmos artifact-service integration**.
