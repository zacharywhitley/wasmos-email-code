# Whisper numerics-validation fixtures

Each subdirectory holds one bundle's numerics fixture — produced by
`scripts/compute_reference.py` and consumed by
`tests/reference_numerics.rs` (+ the composed-wasm stage-3 harness
in `crates/whisper-composed-host/tests/transcribe_reference.rs`).

## Layout

    fixtures/
      whisper-tiny-en/
        input_audio.wav          — verbatim bytes the fixture pipeline read
        mel.json                 — {"n_mels": N, "n_frames": T, "data": [...]}
        greedy_tokens.json       — {"decoder_start_token_id": ..., "eos_token_id": ...,
                                    "pad_token_id": ..., "max_length": ...,
                                    "vocab_size": ..., "tokens": [...], "text": "..."}
        decoder_logits.json      — {"vocab_size": ...,
                                    "per_step_last_logits": [[<f32>...], ...]}
      whisper-base-en/
        ...

The Rust test discovers a fixture when `input_audio.wav` +
`mel.json` are both present.  Additional assertion stages run
based on which sibling files exist:

  * `mel.json` alone — Stage 1 only (mel-spectrogram numerics).
  * `+ decoder_logits.json + greedy_tokens.json` — Stage 2 kicks in:
    the recorded per-step logits are replayed through
    `cognition-greedy-decoder`'s greedy_decode via a mock
    `DecoderStep`, and the resulting token sequence is asserted
    equal to Python's.
  * Stage 3 (composed-wasm) lives in
    `crates/whisper-composed-host/tests/transcribe_reference.rs`
    and activates when `COGNITION_WHISPER_COMPONENT`,
    `COGNITION_WHISPER_MODEL_DIR`, and `COGNITION_WHISPER_FIXTURES`
    env vars are set.

## Generating a fixture

    cd crates/whisper-transcribe-component
    pip install torch transformers soundfile numpy
    python scripts/compute_reference.py \
        --model openai/whisper-tiny.en \
        --audio /path/to/clip.wav \
        --out tests/fixtures/whisper-tiny-en

## Missing fixtures

Whisper has no hand-derivable synthetic fixture (mel spectrograms
aren't closed-form).  A fresh clone runs the harness with zero
fixtures — it discovers nothing and skips cleanly.  Real validation
activates once an operator commits a fixture.

## Tolerance

Mel numerics are asserted with `atol = 1e-3` — whisper's mel
pipeline stacks reflect-pad → windowed STFT → mel-filterbank →
log10, so f32 arithmetic accumulates about the same error as
trocr's preprocess.  If a fixture legitimately needs a looser
tolerance for a specific model, a `tolerance.json` file at the
fixture root can override — schema TBD.
