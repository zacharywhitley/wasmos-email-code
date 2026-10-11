# [Metal] Fix silently-wrong output at graph scale via storage-mode opt-in (fixes #20157)

## Summary

TVM's Metal runtime allocates every device buffer with
`MTLResourceStorageModePrivate`. On Apple Silicon at graph scale (11+
chained producer-consumer dispatches with certain fusion patterns —
tracked in #20157 as "Metal codegen bug"), this triggers a
driver-level correctness failure: outputs are silently wrong,
`cosine(LLVM, Metal) ≈ 0.75` on the repro. Switching the allocation
to `MTLResourceStorageModeShared` (unified memory on UMA — same
physical bytes, stronger cache-coherency guarantees) closes the gate
to numeric equivalence with LLVM.

Adds an env-flag opt-in so callers can select the storage mode
without a rebuild. Default stays `Private` (perf) — this is a
correctness escape hatch, not a default change.

## Reproducer

`~/git/cognition/docs/tvm-metal-codegen-bug-repro/repro.py` — 100
lines, deterministic, single ONNX import. N=11 WaveNet-style blocks;
N=10 works, N=11 fails.

## Fix (diff)

```diff
--- a/src/backend/metal/runtime/metal_device_api.mm
+++ b/src/backend/metal/runtime/metal_device_api.mm
@@
     MTLResourceOptions storage_mode = MTLResourceStorageModePrivate;
+    if (const char* env = std::getenv("TVM_METAL_STORAGE_MODE")) {
+      if (std::strcmp(env, "shared") == 0)  storage_mode = MTLResourceStorageModeShared;
+      if (std::strcmp(env, "managed") == 0) storage_mode = MTLResourceStorageModeManaged;
+    }
     buf = [dev newBufferWithLength:nbytes options:storage_mode];
```

## Verification

| Case                       | Private (default) | `TVM_METAL_STORAGE_MODE=shared` |
| -------------------------- | ----------------: | ------------------------------: |
| WaveNet-style repro (N=11) |  cosine = 0.7556  |               **cosine = 1.0**  |
| Synthetic N=20             |  cosine = 0.7064  |               **cosine = 1.0**  |
| MobileNetV2 (Relax + Metal)|  argmax = 915 ✗   |         **argmax = 470, 5.3 ms**|

All match LLVM to fp32 noise (`max_delta ≤ 2e-5`).

## What this doesn't do

Not a root-cause fix. On UMA, Private and Shared point at the same
physical memory; the difference is driver-side. We ruled out 12
candidates in TVM's compilation and runtime layers (memory planner,
kill-after-use, TIR storage rewrite, per-encoder barriers,
per-dispatch `waitUntilCompleted`, buffer zero-init, and the
codegen output itself — MSL is byte-identical between working and
broken sizes). The bug survives all software-side synchronization
and shows up only with `Private` mode. That points at Metal driver
behavior, not TVM codegen.

## Suggested follow-ups

1. Benchmark `Shared` vs `Private` on typical GPU workloads to
   decide whether the macOS default should flip.
2. If perf holds, promote from env-flag to a target-level config
   (`tvm.target.Target({"kind": "metal", "storage_mode": "shared"})`)
   and default to `Shared` on macOS.
3. File a companion Apple Metal / feedback assistant report with
   the reproducer for driver-side investigation.
