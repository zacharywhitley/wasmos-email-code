# ggml-webgpu-consumer per-token trace

Env-gated CPU wall-time trace inside
`cognition_ggml_adapter::llama_cpp::run_decode`.  Turned on
with `COGNITION_LLM_TRACE=1`; emits one `BENCH:` line per
`generate()` call to stderr.

## Why we care

The E.b-E.k arc landed WebGPU-backed LiteRT inference below
CPU baseline (~70 ms vs ~81 ms warm-median MobileNetV2).
The ggml-webgpu-consumer path (`text-generation.via-ggml-
webgpu.composed.wasm`, Rev 10) is the counterpart for chat
generation and lands its first end-to-end GREEN run at
around 5-10 tok/s inside wasm.  Whether the next-token loop
is bound by:

- prefill (one-shot at the start of a turn)
- sampler.sample (numeric top-k / top-p / temp / sample chain)
- token_to_piece (byte-level decode of one token id)
- batch.clear + batch.add (llama.cpp per-step batch setup)
- ctx.decode (the actual forward pass through the model)

is currently ungrounded speculation.  This trace turns it
into data.

## Reading the output

    BENCH: cognition-ggml-adapter run_decode
      prompt_tokens=42 output_tokens=8
      total_us=1_500_000
      prefill_us=350_000
      sample_total_us=1200
      piece_total_us=200
      batch_total_us=800
      decode_total_us=1_147_000
      per_token_decode_us=143_375
      per_token_total_us=143_750

Reads as:
- `prompt_tokens=42 output_tokens=8` — the workload shape.
- `total_us=1_500_000` — wall time of the whole generate.
- `prefill_us=350_000` — the one-shot prefill of the prompt.
- `*_total_us` — per-phase accumulated over the decode loop.
- `per_token_decode_us` — the `ctx.decode` fraction of one
  decoded token, roughly `decode_total_us / output_tokens`.
- `per_token_total_us` — the whole loop's cost per token,
  excluding one-time prefill: `(total - prefill) / output`.
  `tok/s ≈ 1e6 / per_token_total_us`.

`per_token_total_us` and `per_token_decode_us` should be
close on a healthy path.  A big gap means overhead (sampler,
piece decode, batch setup, or upstream wire-crossings) is
eating a real fraction of the token loop.

## Running

Any test or binary that reaches `run_decode` works.  The
existing `llama_cpp_load` integration test is the most
direct:

    COGNITION_GGML_TEST_MODEL=$PWD/fixtures/gguf/SmolLM2-135M-Instruct-Q8_0.gguf \
    COGNITION_LLM_TRACE=1 \
      cargo test -p cognition-ggml-adapter --features llama-cpp \
        --test llama_cpp_load -- --nocapture

For the composed guest lane:

    COGNITION_LLM_TRACE=1 \
      cargo test -p cognition-openai-server \
        --test chat_composed_ggml_webgpu -- --nocapture

## Cost when disabled

- One env-var lookup at the top of `run_decode`.  ~200 ns.
- Two `Instant::now()` calls straddling the prefill block
  (always run — the value goes unused unless
  `trace_enabled`).  ~40 ns each.
- Four `Instant::now()` pairs per token in the loop (always
  run for the same reason).  ~50 ns each → ~200 ns/token.

At 5 tok/s the added cost is ~1 µs/generate.  At 100 tok/s
it is ~20 µs/generate.  Both are well below any per-token
signal we'd act on.

## Interpreting the numbers

Signals that would prompt action:

- **decode_total dominates**: the forward pass is the cost.
  Real-backend optimization territory (JSPI submit
  batching, WebGPU dispatch fusion — see
  `litert-webgpu-delegate/src/trace.rs` and
  `docs/perf/litert-webgpu-delegate-trace.md`).
- **sample_total dominates**: the sampler chain (temp /
  top-k / top-p / grammar) is heavier than the model.
  Simplify or skip early exits (grammar with empty
  candidate set).
- **piece_total dominates**: token_to_piece byte decode is
  hitting a slow path.  Suggests the model's tokenizer has
  many low-freq entries; batch pieces or precompute.
- **batch_total dominates**: LlamaBatch::clear / add is
  slow.  Reuse the batch across steps rather than clear +
  refill.
- **prefill+total >> decode**: a one-shot cost (chat
  template rendering, session setup) dominates for short
  generations.  Amortize across multi-turn.
