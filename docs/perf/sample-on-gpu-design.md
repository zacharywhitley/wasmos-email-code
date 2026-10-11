# Sample-on-GPU design — llama.cpp fence elimination

Follow-up to commit `87474c6c`.  The Metal fence + 200 KB
GPU→CPU logit copy in `llama_sampler_sample` costs ~15.5
ms/token on SmolLM2-135M-Q8; the sampler chain itself is
41 µs/token.  The knob is to keep argmax on-device and
transfer only the winning token id (4 bytes).

## Prototype viability — verdict: no in-turn landing

Investigated ~/git/llama-cpp-rs/llama-cpp-2 + upstream
llama.cpp headers.  Every public sampling entrypoint
starts with a CPU-side `llama_get_logits_ith(ctx, i)`
call that forces the fence:

- `llama_sampler_sample` (llama.h:1540) — canonical path,
  docstring at 1533 says "Shorthand for get_logits_ith +
  init token_data_array + apply + accept".
- `llama_sampler_apply` (llama.h:1337) — takes a
  pre-built `llama_token_data_array` (CPU-side).  Same
  fence, moved to the caller.
- Nothing else.  A `llama_decode_with_sampler(ctx, smpl,
  batch, ...)` fence-free API is called out as **TODO
  comment** at llama.h:1543:
  ```
  // TODO: extend in the future
  //LLAMA_API void llama_decode_with_sampler(...);
  ```
  Not implemented upstream.

Metal already has GGML_OP_ARGMAX + GGML_OP_ARGSORT
kernels (`ggml/src/ggml-metal/kernels/argsort.metal`,
`ggml-metal-ops.cpp:5094`), so the *primitive* exists.
The gap is exposing them through the `llama_context`
graph — a llama.cpp patch, not a Rust-side change.

## Estimated session count for the real work

- **1-2 sessions** — Patch llama.cpp to expose
  `llama_decode_with_sampler` (or a narrower
  `llama_sample_greedy_on_device` first) as public API.
  Compose an extra ARGMAX op into the model graph after
  the LM head, take the fence AFTER that op instead of
  before.  Return only the token id.  Requires C++
  patch to llama.cpp/src/llama-sampling.cpp + a new
  raw binding in llama-cpp-sys-2's wrapper.h.
- **1 session** — Wire the new API into
  `run_decode` behind an `if let Some(gs) = ...
  on_device_sampler` fast path.  Keep the CPU fallback
  for grammar / temperature / top-k paths that ARGMAX
  can't cover.  Bench + gate on argmax match.
- **Total: ~3 sessions.**

## Alternative: MTP-speculative wiring (viable, orthogonal)

llama-cpp-2 already exposes
`llama_rs_mtp_speculative_{init,begin,process,draft,accept}`
at `~/git/llama-cpp-rs/llama-cpp-2/src/speculative.rs`.
cognition-ggml-adapter has an mtp-speculative feature
gate + `PersistentMtp` bundle, but `run_decode` doesn't
call the speculative draft path.  Wiring:

1. When session has `mtp: Some(PersistentMtp)`, call
   `speculative.draft(K)` to speculate K tokens per step.
2. Batch-decode with `logits: true` on all K positions.
3. `speculative.accept(n_accepted)` to commit + roll back.
4. Amortize the fetch fence over K tokens.

Estimated impact: **~2-3× tok/s speedup** independent of
sample-on-GPU.  Doesn't eliminate the fence — reduces
frequency.

**Estimated cost: ~1 session.**  Smaller commitment
than sample-on-GPU; feature already builds.

## Recommendation

Ship MTP-speculative wiring first (1 session, uses
existing primitive, immediate 2-3× win).  Sample-on-GPU
is the ceiling but needs the upstream llama.cpp patch —
open an upstream issue naming the missing
`llama_decode_with_sampler` and pin its landing before
committing 3 sessions here.

## What this commit does not do

No code changes to cognition-ggml-adapter — the fence
elimination cannot land without either an upstream
llama.cpp patch or an mtp-speculative wiring, both
larger than the fork's scope.
