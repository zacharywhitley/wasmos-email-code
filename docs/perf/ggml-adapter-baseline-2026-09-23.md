# ggml-adapter chat baseline — 2026-09-23

Perf sequence A3 chat-side execution.  Real-hardware
per-phase trace of `run_decode` against SmolLM2-135M-
Instruct-Q8 on Apple M2 Max.

**Updated 2026-09-23 (later same day)** with the split
`sample_fetch` / `sample_apply` trace — the initial
"sampler dominates" reading was a misattribution.  The
actual bottleneck is the GPU→CPU logit-fetch fence per
token, mirroring #1's LiteRT WebGPU poll-dominates
finding.

Command:

    COGNITION_GGML_TEST_MODEL=$PWD/fixtures/gguf/SmolLM2-135M-Instruct-Q8_0.gguf \
    COGNITION_LLM_TRACE=1 \
    scripts/native-build.sh test --release -p cognition-ggml-adapter \
      --features llama-cpp --test llama_cpp_load -- --nocapture \
      llama_cpp_backend_loads_real_gguf_and_reaches_generate

## Results — split trace (canonical)

    BENCH: cognition-ggml-adapter run_decode
      prompt_tokens=5 output_tokens=8
      total_us=158194                  ~158 ms wall
      prefill_us=7125                  ~7 ms one-shot
      sample_total_us=124664           125 ms across 8 tokens
        sample_fetch_us=124338         **99.7% of sampler time**
        sample_apply_us=326            0.3% of sampler time
      piece_total_us=18                ~2 µs / token
      batch_total_us=0                 below granularity
      decode_total_us=6349             6.3 ms across 8 tokens
      per_token_decode_us=793          **0.8 ms / token forward pass**
      per_token_total_us=18883         ~19 ms / token wall

## Results — earlier merged trace (pre-split, misattributes)

    total_us=283797  prefill_us=169211  sample_total_us=86644
    piece_total_us=15  batch_total_us=0  decode_total_us=12792
    per_token_decode_us=1599  per_token_total_us=14323

The earlier merged trace lumped GPU→CPU fetch into
sample_total.  The prefill_us=169 ms was almost certainly
a debug-build artifact — the split-trace run reproduced
~7 ms prefill under release, consistent with a real
Metal-backed llama.cpp on Apple M2 Max.

## Derived numbers

- **~70 tok/s wall-clock** (`1e6 / per_token_total_us`).
- **~625 tok/s raw decode** (`1e6 / per_token_decode_us`) —
  the GPU model forward pass alone.
- **12.7 ms / token of overhead** — everything between
  the sampler picking one token and the next decode step
  starting.  That's 89% of per-token wall time.

## Finding: GPU→CPU logit fetch is the real bottleneck

    sample_fetch_us / output_tokens = 124338 / 8 = 15542 µs/token
    sample_apply_us / output_tokens =    326 / 8 =    41 µs/token
    per_token_decode_us              =              793 µs/token

**The sampler CHAIN takes 41 µs/token — negligible.**
The 15.5 ms/token that looked like "sampler cost" in the
pre-split trace is actually the **GPU→CPU logit-fetch
fence** that llama_sampler_sample() does as its first
step.  Metal's command-buffer complete-wait plus the
~200 KB (50k f32) copy across the CPU-GPU boundary
lands at ~15 ms per fetch on this hardware.

This is the same shape as the LiteRT WebGPU delegate's
poll-dominates finding (see docs/perf/litert-webgpu-
baseline-2026-09-23.md): CPU has to wait for GPU state
per token, and the fence wait dwarfs the actual compute.
The decode itself is 0.8 ms/token — the GPU can produce
tokens much faster than we can fetch them.

## Follow-up landed 2026-09-23 (mid-day)

- Split `sample_total` into `sample_fetch_us` + `sample_apply_us`
  in `run_decode`.  Confirmed the cost lives in the fetch fence,
  not the sampler chain.
- Strengthened MTP graceful-fallback so non-MTP models don't
  error mid-decode (`9d579ad7`).  8/8 llama-cpp-load tests pass
  under `--features llama-cpp,mtp-speculative`.
- Added `scripts/fetch-mtp-fixture.sh` (DeepSeek-V2-Lite +
  GLM-4-9B-MTP presets) so a future perf session can measure
  the actual MTP speedup against a real MTP-capable fixture.
  Not run in-turn because the smallest MTP-capable GGUF is
  ~15 GB and downloading mid-session would burn the whole
  budget on bandwidth.

## Concrete follow-up levers (revised)

1. **Sample-on-GPU.**  Push the sampler chain into a
   Metal command buffer.  argmax + top-k + top-p all fit
   in a compute kernel; only the winning token id
   (single i32) needs to cross the boundary per step.
   Estimated impact: 15 ms/token → sub-millisecond fetch
   (single i32 vs 200 KB f32 array).  Big architectural
   change; sits atop llama.cpp's existing
   `llama_sampler_sample_greedy` path.
2. **Speculative decoding.**  Sample K tokens ahead
   using a fast draft model, verify them in one batched
   decode.  Amortizes the fetch fence over K tokens.
   llama.cpp has this via `LlamaSampler::mtp` (memory
   `[[mtp-speculative]]` — already a feature-gated code
   path in this adapter).  Wiring it into the default
   generate() would ship a ~2-3× tok/s speedup without
   architectural changes.
3. **Bench multiple model sizes.**  On a 1B model the
   forward pass grows (~10-15 ms/token vs 0.8 ms here)
   while the fetch stays at ~15 ms/token → ratio
   compresses to near-parity.  On a 7B model the fetch
   is negligible fraction.  The sample-on-GPU win
   applies mostly to small models where fetch dominates.
4. **Prefill for continuation** (unchanged).  Multi-turn
   chat should reuse KV via cognition-llm's Phase 1.6
   FsPrefixCache (already shipped per memory
   `cognition_llm_phase_1_6_shipped`).

## Prerequisites for re-running

- Fixture: `fixtures/gguf/SmolLM2-135M-Instruct-Q8_0.gguf`
  (135 MB via `scripts/fetch-chat-model-fixture.sh`).
- Linker: `scripts/native-build.sh` MUST wrap the cargo
  invocation.  Direct `cargo test` on a workstation with
  `wsvm` on PATH fails linking with `library 'clang_rt.osx'
  not found` per `.cargo/config.toml` §L70.

## What this DOES

- First real per-phase chat trace ever captured for this
  workspace.
- Quantifies the sampler cost as the dominant per-token
  overhead on small models.
- Names the concrete next lever (skip samplers on greedy
  path).

## What this does NOT do

- Doesn't fix the sampler.  Follow-up commit.
- Doesn't cover multiple model sizes yet.  Need Qwen2.5-
  0.5B + Llama-3.2-1B runs to confirm the ratio pattern.
- Doesn't measure the ggml-webgpu-consumer path
  (composed component with wgpu backend).  That path
  runs through openai-server's chat_composed_ggml_webgpu
  E2E test; adding a trace there is a next step.
