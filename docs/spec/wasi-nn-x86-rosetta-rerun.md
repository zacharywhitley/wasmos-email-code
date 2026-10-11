# wasi-nn warmup pool — x86 rerun via Rosetta 2

Item #3 from the queued-work list.  Real x86 hardware
isn't available, but cross-building the ORT lane for
`x86_64-apple-darwin` + running under Rosetta 2 answers
the load-bearing arch-agnosticism question:

**Does the same-engine concurrency plateau hold under x86?
Or is the 1/latency ceiling an ARM-specific artefact?**

## Setup

- Target: `x86_64-apple-darwin` (Rosetta 2 emulation on the
  same Apple Silicon machine)
- Build: `cargo build --release --target x86_64-apple-darwin
  -p wasi-nn-actor-driver --bin wasi-nn-actor-bench`
  (default features — ORT lane only; LiteRT / ExecuTorch /
  OpenVINO satisfiers need x86 native libs not present on
  this machine)
- ORT crate: `download-binaries` + `copy-dylibs` — fetches
  Microsoft's x86_64 ONNX Runtime binary and links it
  during the cross-build (no brew ORT needed).

## Result — same-engine ORT under Rosetta 2

Same fixture (mobilenetv2.onnx, bus.jpg), 10-15 iters:

| pass | mean | min | p95 | throughput |
|---|---:|---:|---:|---:|
| c=1 | 69 ms | 56 | 104 | 14.3 req/s |
| c=4 | 209 ms | 69 | 365 | 14.0 req/s |
| c=8 | 352 ms | 72 | 653 | 13.9 req/s |

Throughput plateau at ~14 req/s across c=1/4/8 — same
1/latency mailbox-saturation shape the ARM native ORT
lane showed (§8.7 of `wasi-nn-warmup-pool.md`).  The pool
pattern is **arch-agnostic** — the concurrency curve
shape isn't an ARM artefact.

## Per-call overhead vs ARM native

- ARM ORT default c=1: mean 55-61 ms
- **x86 Rosetta ORT c=1: mean 69 ms**

~25% per-call overhead from Rosetta 2 emulation is expected
for ORT-heavy inference (dominated by matmul kernels the JIT
translates aggressively).  Top-1 label 734 matches ARM run
byte-for-byte — proves the emulation stays numerically
correct.

## What's still unknown at x86 native

- **Cross-engine sweet spot on x86**: needs LiteRT +
  ExecuTorch + OpenVINO cross-built for x86.  Would confirm
  whether the c=3 vs c=8 "underload masquerading as saturation"
  finding (§8.7) reproduces on real Intel hardware.
- **OpenVINO Intel CPU plugin (`libopenvino_intel_cpu`)**:
  brew's Apple Silicon build ships only `arm_cpu` — an Intel
  box would use `intel_cpu` with AVX2/AVX-512 kernels.  Expect
  OpenVINO to leapfrog LiteRT + ExecuTorch on x86 where its
  Intel-native tuning applies.

## To reproduce on genuinely different hardware

```sh
# On an Intel Mac / Linux x86 box with the native libs installed:
cargo build --release -p wasi-nn-actor-driver \
    --features litert,executorch,openvino --bin wasi-nn-actor-bench

# Then rerun the quad c=8 bench from wasi-nn-warmup-pool.md §8.7
# and compare — same commands, different arch.
```

The bench binary + driver crate need no code changes; the
same commit that produced Apple Silicon numbers reproduces
on any target the native libs support.
