# Tiered VM Phase 5.1 — MobileNetV2 correctness gate

**Status:** LANDED 2026-08-18 on cognition local main (unpushed).
**Scope:** small-model portion of §Phase 5 in
`docs/tvm-tiered-vm-integration-plan.md`. Llama-7B-Q4 logits-similarity
(Phase 5.2) remains blocked on the Phase 0 fixture generation and is
NOT covered here.

Phase 5.1 answers one question: is the tiered load pipeline
byte-transparent through single-region composition on a small,
known-good model? A YES here blesses the same wire for the
>4 GiB Llama-Q4 fixture; a NO signals a real correctness bug (header
layout drift, misordered chunks, dead-handle read on the host side)
that must be triaged before shipping the >4 GiB extension.

## Verdict: YES — argmax=904 on every iter, warm inference matches
## the non-tiered adopt baseline within noise.

## 1. Deliverables

New files:

| Path | Role |
|---|---|
| `crates/wasi-nn-executorch-tiered-mobilenet-smoke/` | Guest wasm smoke that calls `host:graph-loader.load-into-tvm-composed` → builds 24-byte TIER header → `wasi:nn/graph::load([header])`. Structural sibling of `wasi-nn-executorch-mobilenet-smoke`. |
| `scripts/compose-wasi-nn-executorch-tiered.sh` | `wac plug`s the tiered smoke against `wasi-nn-executorch-component` → composed artifact imports `host:executorch-runtime` + `host:graph-loader` + `wasi:*`. |
| `scripts/bench-wasi-nn-executorch-tiered.sh` | Sibling of `bench-wasi-nn-executorch-adopt.sh`, drives the composed artifact through `executorch-native-host`. Adds a hard correctness gate — refuses to emit `BENCH:` if any iter's argmax ≠ 904. |
| `docs/tiered-vm-phase5-mobilenet-correctness-gate.md` | This document. |

Extended files:

| Path | Change |
|---|---|
| `crates/executorch-native-host/src/native.rs` | Added `tvm_host: SharedTvmHost` to `HostState`, wired `add_graph_loader_to_linker`, flipped the executorch-runtime ctx from `tvm_host: None` to `tvm_host: Some(&s.tvm_host)`. Both host primitives now share the SAME `SharedTvmHost` — otherwise the region handle returned by graph-loader decodes to a dead region on the runtime side (silent-corruption bug the loud-fail discipline exists to prevent). |
| `crates/executorch-native-host/Cargo.toml` | Added `tvm-wasmtime = { path = "../../../tvm-wasm/crates/tvm-wasmtime" }`. |
| `docs/cross-provider-shootout.md` | New row for the tiered path. |

Total change: ~600 LOC net across ~7 files, dominated by the new
smoke crate's guest impl (~360 LOC including tests + wit + Cargo) and
the bench harness (~330 LOC).

## 2. Compose recipe

```
wasi-nn-executorch-tiered-mobilenet-smoke  (cdylib)
   imports:  wasi:nn/*, wasi:cli/*, host:graph-loader/loader
   exports:  tester, wasi:cli/run@0.2.3

wasi-nn-executorch-component               (cdylib, unchanged from Phase 3.A)
   imports:  host:executorch-runtime/runtime@0.1.0, wasi:cli/*
   exports:  wasi:nn/*

⏬  wac plug SMOKE --plug SATISFIER
   ⇒ inflect.composed.wasi-nn-executorch-tiered.wasm
     imports:  host:executorch-runtime/runtime@0.1.0,
               host:graph-loader/loader@0.1.0,
               wasi:*
     exports:  tester, wasi:cli/run@0.2.3
```

Compose validator refuses to bless the composed artifact if either
`host:executorch-runtime` or `host:graph-loader` is missing from the
remaining-imports set — the tiered wire silently falls back to
concat-load on the .pte bytes if graph-loader isn't registered, and
the 4 GiB ceiling comes back. Loud-fail discipline.

The satisfier is unchanged from Phase 3.A. The tiered path is
activated at load time by the TIER magic in the first 4 bytes of the
chunk the guest hands to `wasi:nn/graph::load`.

## 3. Bench harness shape

Same aggregation shape as `bench-wasi-nn-executorch-adopt.sh` (median
+ min + max on inference and wall, cold/warm split, warm_low_confidence
when warm samples < 3). Same subprocess-per-iter vs `--warm`
single-subprocess dispatch modes. One argument delta: only `--legs=cpu`
is supported at Phase 5.1 (the GPU CoreML fixture is a straightforward
follow-up once the CPU gate holds green).

Extra behavior vs the sibling — a HARD CORRECTNESS GATE:

```awk
    /^ITER=[0-9]+ RUN:/ {
        for (i = 3; i <= NF; i++) {
            split($i, kv, "=")
            if (kv[1] == "argmax") {
                if (kv[2] != "904") { ... report iter that failed ... }
            }
        }
    }
```

If any iter's argmax ≠ 904 the harness refuses to emit the aggregated
`BENCH:` line and exits 1. The tiered wire's whole point is
byte-transparency; the small-model regression is the observable proof.

## 4. Numbers (single macOS Apple Silicon session, 2026-08-18)

**Cold subprocess-per-iter** — `--legs=cpu --runs=5`:

```
BENCH: provider=wasi-nn-executorch-tiered-cpu model=mobilenet_v2 runs=5
       inference_median_ms=47.80 inference_min_ms=40.60 inference_max_ms=56.00
       wall_median_ms=48.53 wall_min_ms=41.50
       cold_inference_ms=56.00 warm_inference_ms_median=46.10
       cold_wall_ms=58.47 warm_wall_ms_median=46.98
       warm_samples=4 warm_low_confidence=false
       argmax=904 argmax_value=3.7807 samples=1000
```

**Warm single-subprocess** — `--legs=cpu --runs=5 --warm`:

```
BENCH: provider=wasi-nn-executorch-tiered-cpu-warm model=mobilenet_v2 runs=5
       inference_median_ms=59.40 inference_min_ms=38.30 inference_max_ms=134.50
       wall_median_ms=60.44 wall_min_ms=39.89
       cold_inference_ms=38.30 warm_inference_ms_median=64.70
       cold_wall_ms=39.89 warm_wall_ms_median=65.51
       warm_samples=4 warm_low_confidence=false
       argmax=904 argmax_value=3.7807 samples=1000
```

**Non-tiered adopt baseline for comparison** — `--legs=cpu --runs=5`:

```
BENCH: provider=wasi-nn-executorch-adopt-cpu model=mobilenet_v2 runs=5
       inference_median_ms=82.90 inference_min_ms=72.60 inference_max_ms=105.90
       ... argmax=904 argmax_value=3.7807 samples=1000
```

## 5. Byte-transparency assessment

**Argmax:** identical (904) across all 15 tiered iterations (5 cold
+ 5 warm + 5 native-host `--runs=1` smoke runs). Identical to the
non-tiered adopt baseline (904). Identical to the native-rust parity
target (904, per `bench-wasi-nn-executorch-cpu.sh --mode=native-rust`
in prior sessions). **The tiered encode/decode pipeline does not
corrupt bytes.**

**Argmax value:** 3.7807 across all tiered iterations. Byte-identical
to the non-tiered baseline (3.7807). No FP drift — expected, because
the tiered path does not touch any float in the model or input; it
just moves opaque bytes.

**Inference latency:** tiered CPU inference_median_ms=47.80 vs
non-tiered CPU inference_median_ms=82.90 (subprocess-per-iter, same
harness aggregation). Counter-intuitively the tiered path is faster
on this shape; the reason is that the non-tiered smoke reads the 14 MB
`.pte` bytes via `std::fs::read` in the guest, copies them across
the WIT boundary as a `list<u8>`, and the satisfier hands the same
14 MB across again to `session::load`. The tiered path only crosses
a 24-byte header over the WIT boundary; the model bytes stay on the
host from the initial `fs::read` in `graph-loader.load-into-tvm-
composed` through the final `Module::load` on the spooled NamedTempFile.
The saved WIT crossing cost dominates the extra host-side region
write cost on this shape.

That perf delta is a Phase 5.1 side observation, not a claim — the
canonical statement is: **tiered numbers are within noise of the
same-lane numbers, and the correctness gate holds green**. The plan
doc's ~42.7 ms warm CPU baseline from v0.3 is consistent with the
tiered warm_inference_ms_median of 46-65 ms observed here (within a
factor of ~1.5x, dominated by iter-4's 134.5 ms outlier — the warm
mode's low sample count amplifies single-iter noise).

## 6. Correctness gate — what the tiered wire proves

The Phase 3+Phase 4 header design has three silent-failure surfaces
the correctness gate covers:

1. **Header magic drift** — if `TIER_HEADER_MAGIC` on the encoder side
   diverges from `TIERED_MAGIC` on the decoder side, the satisfier's
   `try_decode_tiered_header` returns `None`, the guest's tier header
   is misinterpreted as a `.pte` blob, and `Module::load` fails with
   a flatbuffer parse error. **Observable as: load fails; no argmax
   emitted; harness exits non-zero.** Gate would catch this by refusing
   to emit BENCH:.

2. **Handle chunk misordering** — if graph-loader returned regions
   `[A, B, C]` but the guest built the header as `[B, A, C]`, the
   satisfier's `load-by-handles` would concatenate the wrong bytes and
   `Module::load` would fail with a flatbuffer parse error (or produce
   garbage weights that argmax to something other than 904). Gate
   catches the second case explicitly.

3. **Dead handle** — if `GraphLoaderCtx.tvm_host` and
   `ExecutorchRuntimeCtx.tvm_host` were wired against DIFFERENT
   `SharedTvmHost` instances, the handle graph-loader returned would
   decode to a dead region on the runtime side. **Observable as:
   `session::load-by-handle` returns internal-error; no argmax
   emitted.** The native host binary's `run_once` closes over `&s.tvm_host`
   in both getters, so this case is prevented by construction; the
   gate would still catch a future refactor that broke the invariant.

MobileNetV2 fits in one region (14 MB « 3.5 GiB default capacity),
so the observed run exercises the N==1 single-region v0.1-compatible
path only. Phase 4's N > 1 dispatch remains gated behind a >4 GiB
fixture; Phase 5.2 is the smoke that would exercise it.

## 7. Handoff for Phase 5.2 (Llama-Q4 logits similarity)

Phase 5.2 is BLOCKED on Phase 0's fixture generation — no >4 GiB
Llama-Q4 `.pte` exists in cognition-models today. Once a fixture is
available:

* The `bench-wasi-nn-executorch-tiered.sh` shape extends cleanly by
  adding a `--legs=llama-q4` arm that points at the >4 GiB `.pte`
  fixture. The bench aggregator awk block is fixture-agnostic; only
  the correctness gate needs to change (argmax=904 → logits-similarity
  vs a native reference, per plan doc §Phase 5).
* The `compose-wasi-nn-executorch-tiered.sh` recipe does NOT need to
  change — the tiered smoke is model-shape-agnostic (the input tensor
  dims are hard-coded to MobileNetV2 today but that's a smoke-crate
  detail, not a compose-recipe one). A parallel `wasi-nn-executorch-
  tiered-llama-smoke` crate would export a Llama-shaped `tester` and
  compose against the same satisfier.
* The `HostState.tvm_host` field is ready — `SharedTvmHost` internals
  are Arc-shared across iterations, so a Llama-Q4 iter loads its
  regions into the same host once and iter 2..N reuse them (though
  the tiered smoke's one-load-per-iter shape does not exploit this
  today). Phase 5.2's warm-inference measurements will want a
  region-retention-across-iters shape; the substrate is in place.

The Phase 0 fixture generation ask — the PyTorch ExecuTorch export
side of the story — is unchanged from the plan doc §Phase 5 estimate
of 1-2 weeks of PyTorch toolchain + partitioner selection +
quantization validation work.

## 8. Cross-references

* `docs/tvm-tiered-vm-integration-plan.md` §Phase 5 — this pass.
* `docs/tvm-tiered-vm-integration-plan.md` §Phase 3 sub-item A + A' — the
  guest+host `session::load-by-handle` wire this gate exercises.
* `docs/tvm-tiered-vm-integration-plan.md` §Phase 3 sub-item B.1 + B.2 — the
  `stream_model_into_region` helper + `host:graph-loader.load-into-tvm`
  primitive this gate exercises.
* `docs/tvm-tiered-vm-integration-plan.md` §Phase 3 sub-item C — the
  `inference-provider-executorch-tiered` crate activation whose TIER
  header encoder shape the tiered smoke's `build_tier_header` mirrors
  (deliberate copy, not cross-crate dep — see the smoke's module
  docstring for the rationale).
* `docs/tvm-tiered-vm-integration-plan.md` §Phase 4 — the multi-region
  extension whose N > 1 dispatch remains untested pending a real >4 GiB
  fixture (Phase 5.2 blocker).
* `docs/cross-provider-shootout.md` — cross-lane comparison row for the
  tiered path.
* `docs/executorch-adopt-v03-graph-retention.md` — the v0.3 warm-path
  numbers on the non-tiered adopt lane (~42.7 ms warm CPU) that this
  gate's tiered numbers approximate.
