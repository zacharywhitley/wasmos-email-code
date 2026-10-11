# LiteRT WebGPU baseline — 2026-09-23

Perf sequence A3 execution.  Real-hardware bench of the
LiteRT WebGPU delegate on MobileNetV2, Apple M2 Max,
`bench-wasi-nn-litert-webgpu-plugin.sh`, 10 warm runs + 3
warmup, 1001 samples per run.

## Results

| State | warm_median_ms | warm_min_ms | argmax |
|---|---:|---:|---:|
| E.i baseline (`ac8f01b4`) | 86.35 | 77.30 | 795 ✓ |
| E.j shared-device (`54e3dfa9`) | 104.55 | 63.80 | 795 ✓ |
| E.k Add-fusion (`5fe88f09`) | 129.90 | 117.90 | **620 ✗** |
| HEAD (E.k disabled, this session) | **65.70** | **61.50** | 795 ✓ |

## What happened

- **E.j landed measurable perf wins on real hardware.**
  Warm-min dropped from 77.3 → 63.8 ms (18% cut) as the
  shared wgpu Device+Queue skipped the ~25 ms init cost
  from the second onward.  Warm-median flapped due to
  variance (max 180 ms in the E.j run), but min is the
  load-bearing signal per `docs/perf/ort-fork-jspi-
  variance-floor.md`.
- **E.k Add-into-Conv fusion broke correctness.** Argmax
  drifted from 795 to 620 with the E.k landing; bisect
  confirmed the E.k commit as the introducer.  E.j alone
  preserved argmax; E.k alone broke it.
- **HEAD state (this session) restored argmax=795** by
  `#if 0`-gating the E.k Add-fusion peephole body.  The
  `has_fused_add` flag on `CachedNodeInfo` and the with-
  add-in variant in the Conv/DwConv WGSL emitters stay
  live (they inspect a zero flag and emit the original
  4-binding layout unchanged), so re-enabling E.k is a
  targeted one-flag flip once the correctness gate holds.
- **E.j win + E.k disable together beat the E.i baseline**
  by a substantial margin (86 → 65 ms warm-median).  The
  E.j session-cold amortization compounds across the 10
  warm runs each with its own delegate creation, and the
  device init that no longer runs per session shows up
  as a lower per-run floor.

## E.k regression — investigation notes for the resumer

Fresh session picking this up should:

1. **Load memory** `[[dispatch-configured-perf-lever-wip]]`,
   `[[batched-dispatch-attempts-1-9-retired]]` — prior perf
   pockets that broke correctness the same way.
2. **Read** `docs/perf/litert-webgpu-delegate-trace.md` +
   `crates/litert-webgpu-delegate/csrc/webgpu_delegate.cc`
   §3 Phase E.k block — the disabled peephole body is
   verbatim behind `#if 0`.
3. **Hypotheses to test in order** (cheapest first):
   - **The bind-group builder's tensor-reuse handling.**
     `base_side` is often the block_input tensor read
     earlier by the block's expansion Conv.  When E.k
     bolts it onto the final Conv as `add_base`, the same
     tensor appears twice in the subgraph.  Check whether
     `WebGpuEnsureTensorBuffer` is idempotent per tensor
     id (it seems so from the code) and whether the two
     bind groups reference the same wgpu::Buffer.
   - **The Conv1x1 WGSL emit correctness.**  MobileNetV2's
     residual-lane Conv is 1x1 pointwise.  Hand-render the
     WGSL for K_H=K_W=1, stride=1, pad=0, has_fused_add=1
     and verify the `add_base[idx]` read is correct
     (`idx` is flat NHWC output index; add_base has same
     NHWC shape → good).
   - **The E.h needs_readback interaction.**  needs_readback
     runs AFTER E.k and re-walks the plan through
     `GetNodeAndRegistration`, but that returns the
     ORIGINAL nodes' tensor inputs (not the fused ones).
     Check whether that inconsistency causes a real
     tensor's buffer to be freed early or read stale.
   - **The stability of `context->tensors[base_side].dims`
     across the fusion**.  If the base tensor is a
     LiteRT arena-allocated intermediate whose slot gets
     reused by a later tensor in the subgraph, our
     `input_dims[3]` snapshot is fine but the runtime
     read might see garbage.  Unlikely on the WebGPU
     lane (buffers are per-tensor-id) but worth ruling
     out.
4. **Verification loop** — every hypothesis fix should
   run `bench-wasi-nn-litert-webgpu-plugin.sh` and gate
   on argmax=795.  The bench takes ~30 s cold + 15 s per
   run so a fix-verify cycle is quick.

## Trace collector wiring (A3 blocked)

Wanted to capture per-phase encode/submit/poll splits
from the Phase B trace collector to attach here.  Two
issues surfaced:

1. `LITERT_WGPU_TRACE=1` in the parent shell propagates
   through the wasmtime store's env to the guest, but
   the trace collector lives in the delegate's HOST
   process (Rust-side wgpu_bridge.rs), NOT the guest.
   The env DOES reach the host — but the C delegate
   never calls `litert_wgpu_trace_flush()` at the end of
   an Invoke, so the samples accumulate in the ring and
   are never emitted.
2. Wiring the flush from the C delegate is a small
   follow-up (add a call to `litert_wgpu_trace_flush()`
   from `WebGpuKernelInvoke`'s tail once per top-level
   Invoke).  Deferred so this session can move to A4-E
   without spending its budget on a diagnostic follow-up.

## What this DOES

- Confirms real-hardware measurements of E.j (win) and
  E.k (regression).
- Restores argmax=795 correctness at HEAD.
- Nets 86 → 65 ms warm-median vs. E.i baseline — the
  session-cold amortization from E.j landing.
- Captures investigation notes so E.k reintroduction
  isn't from-scratch cold work.

## What this does NOT do

- Doesn't re-enable E.k Add-fusion.  That waits on the
  correctness fix.
- Doesn't produce trace splits.  Requires the C-side
  flush hook, deferred.
- Doesn't refresh the ORT-fork bench (D level 1 —
  separate repo).
