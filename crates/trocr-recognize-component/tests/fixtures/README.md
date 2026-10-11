# TrOCR / Donut / Nougat numerics-validation fixtures

Each subdirectory holds one bundle's numerics fixture — produced by
`scripts/compute_reference.py` and consumed by
`tests/reference_numerics.rs`.

## Layout

    fixtures/
      trocr-base-printed/
        input_image.png          — verbatim bytes the fixture pipeline read
        preprocess.json          — {"shape": [1, 3, H, W], "pixel_values": [...]}
        encoder_output.json      — {"shape": [1, N, D], "hidden_states": [...]}
        greedy_tokens.json       — {"decoder_start_token_id": ..., "eos_token_id": ...,
                                    "pad_token_id": ..., "max_length": ...,
                                    "vocab_size": ..., "tokens": [...], "text": "..."}
        decoder_logits.json      — {"vocab_size": ...,
                                    "per_step_last_logits": [[<f32>...], ...]}
      trocr-base-handwritten/
        ...
      donut-base/
        ...

The Rust test discovers a fixture when `input_image.png` +
`preprocess.json` are both present.  Additional assertion stages
run based on which sibling files exist:

  * `preprocess.json` alone — Stage 1 only (preprocess numerics).
  * `+ decoder_logits.json + greedy_tokens.json` — Stage 2 kicks in:
    the recorded per-step logits are replayed through
    `cognition-greedy-decoder`'s greedy_decode via a mock
    `DecoderStep`, and the resulting token sequence is asserted
    equal to Python's.  Validates the argmax + EOS + max-len
    termination logic against real model output.
  * `+ encoder_output.json` — reserved for the composed-wasm-driven
    stage 3 (end-to-end via trocr-composed-host).  Read by future
    tests in `crates/trocr-composed-host/tests/`.

## Generating a fixture

    cd crates/trocr-recognize-component
    pip install torch transformers pillow numpy
    python scripts/compute_reference.py \
        --model microsoft/trocr-base-printed \
        --image /path/to/receipt.png \
        --out tests/fixtures/trocr-base-printed

The Python side is byte-stable given a fixed `(model, image)` — HF's
processors are deterministic — so a committed fixture stays valid
across machines.

## Missing fixtures

`tests/reference_numerics.rs` is a **soft-gate**: it skips gracefully
(with a `println!` explaining what's missing) when no fixture dir
is present.  That lets `cargo test` stay green on a fresh clone and
turns on numeric assertions the moment an operator commits their
first bundle fixture.

## Tolerance

Preprocess numerics are asserted with `atol = 1e-4` — HF's processor
uses f32 arithmetic and the `image` crate's bilinear kernel matches
PIL's `Image.BILINEAR` pixel-center convention exactly, so any
larger deviation surfaces a real bug.  Encoder + decoder are locked
tighter (`atol = 1e-3`) because logits differences at that scale
would still argmax to the same token.  If a fixture legitimately
needs a looser tolerance for a specific model, a `tolerance.json`
file at the fixture root can override — schema TBD.
