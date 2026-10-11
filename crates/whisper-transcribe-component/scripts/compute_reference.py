#!/usr/bin/env python3
"""
Produce numerics-validation fixtures for `whisper-transcribe-component`.

Reads a Whisper bundle + a WAV file, drives HF's `WhisperProcessor` and
`WhisperForConditionalGeneration` end-to-end, and emits fixture files the
Rust test suite (`tests/reference_numerics.rs`) loads back to assert
byte-exact numerics against the composed component's output.

Fixtures produced under `<out-dir>/`:

  input_audio.wav              (copy of the source WAV so the fixture is portable)
  mel.json                     {"n_mels": 80, "n_frames": 3000, "data": [...]}
  decoder_logits.json          {"vocab_size": ..., "per_step_last_logits": [[...], ...]}
  greedy_tokens.json           {"decoder_start_token_id": ..., "eos_token_id": ...,
                                "tokens": [<generated ids>], "text": "<detokenized>"}

The Rust test loads these three, runs each stage of the pipeline against
the same input, and asserts:

  * mel::compute_log_mel(wav_samples, cfg, filters) matches mel.json
    within `atol = 1e-4`.
  * greedy_decode fed the recorded per-step logits produces the token
    sequence in greedy_tokens.json.
  * Full composed-wasm run (via whisper-composed-host) produces text
    matching greedy_tokens.json's "text" — activated by env vars, same
    shape as trocr's stage-3 harness.

USAGE
-----

  pip install torch transformers soundfile numpy
  python compute_reference.py \\
      --model openai/whisper-tiny.en \\
      --audio path/to/clip.wav \\
      --out ../tests/fixtures/whisper-tiny-en

`--model` accepts EITHER an HF repo id OR a local directory
containing an already-downloaded HF snapshot (config.json +
preprocessor_config.json + generation_config.json + tokenizer files
+ pytorch_model.bin or model.safetensors, at the directory root).
HF's `from_pretrained` handles both shapes.

**Preferring the local-path shape:** the workspace's `cognition-hf
fetch` already downloads bundles via `xet_fetch::fetch_all_blocking`
(Xet-aware CAS transport).  Pointing this script at that on-disk
copy instead of an HF repo id skips a redundant download AND
sidesteps whether the operator's `huggingface_hub` has the `[xet]`
extra installed.

Typical local-path flow:

  # Step 1 — one-time Xet-aware fetch into a local snapshot dir.
  cognition-hf fetch <card-dir> --into /tmp/hf-cache/openai-whisper-tiny.en --exec

  # Step 2 — point this script at the local snapshot.
  python compute_reference.py \\
      --model /tmp/hf-cache/openai-whisper-tiny.en \\
      --audio path/to/clip.wav \\
      --out ../tests/fixtures/whisper-tiny-en

The Python side is deliberately minimal — no CLI framework, no argparse
tricks, just enough to produce a stable fixture.  Same discipline as
`trocr-recognize-component/scripts/compute_reference.py`.
"""

import argparse
import json
import shutil
import sys
from pathlib import Path


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--model",
        required=True,
        help="HF repo id (openai/whisper-tiny.en, etc.) OR a local "
        "directory containing an already-downloaded HF snapshot.  Passed "
        "straight to WhisperProcessor.from_pretrained + "
        "WhisperForConditionalGeneration.from_pretrained — both accept either "
        "shape.  Prefer a local dir when you've already run "
        "`cognition-hf fetch --into <dir> --exec` (Xet-aware transport); "
        "that skips a redundant download AND sidesteps the "
        "huggingface_hub[xet] extra requirement.",
    )
    parser.add_argument(
        "--audio",
        required=True,
        type=Path,
        help="Path to a WAV the fixture pipeline reads.  Copied verbatim into "
        "<out-dir>/input_audio.wav so the Rust side reads the exact same bytes.",
    )
    parser.add_argument(
        "--out",
        required=True,
        type=Path,
        help="Directory the fixture files land in.  Created if absent.",
    )
    parser.add_argument(
        "--max-tokens",
        type=int,
        default=448,
        help="Cap on decoder loop length — matches whisper's default max_length.",
    )
    args = parser.parse_args()

    # Detect local-dir vs HF-repo-id mode so we can name it in the
    # startup print.  HF's from_pretrained accepts both without
    # branching but the mode message keeps "am I re-downloading?"
    # answered up-front.
    model_arg = args.model
    model_is_local = Path(model_arg).is_dir()

    try:
        import numpy as np
        import soundfile as sf
        import torch
        from transformers import WhisperForConditionalGeneration, WhisperProcessor
    except ImportError as e:
        print(
            f"missing dependency: {e}.  Install via `pip install torch "
            "transformers soundfile numpy` and rerun.",
            file=sys.stderr,
        )
        return 2

    args.out.mkdir(parents=True, exist_ok=True)

    if model_is_local:
        print(f"model:       local snapshot at {model_arg} (no HF Hub fetch)")
    else:
        print(
            f"model:       HF repo id {model_arg!r} — will fetch via "
            "huggingface_hub (Xet-enabled iff `huggingface_hub[xet]` is installed; "
            "prefer a local dir populated by `cognition-hf fetch` to skip this)"
        )

    # 1. Copy the input WAV verbatim.
    shutil.copyfile(args.audio, args.out / "input_audio.wav")
    samples, sr = sf.read(args.audio, dtype="float32", always_2d=False)
    if samples.ndim > 1:
        samples = samples.mean(axis=1)  # mono downmix
    print(f"audio:       {samples.shape[0]} samples @ {sr} Hz")

    # 2. Mel spectrogram — HF's WhisperFeatureExtractor implements the
    #    same recipe the Rust `mel.rs` module ports: reflect-pad,
    #    Hann-windowed STFT, mel-filterbank, log10, normalize.
    processor = WhisperProcessor.from_pretrained(args.model)
    features = processor.feature_extractor(
        samples, sampling_rate=sr, return_tensors="pt"
    ).input_features  # [1, n_mels, n_frames]
    mel_np = features.detach().cpu().numpy()[0]  # [n_mels, n_frames]
    (args.out / "mel.json").write_text(
        json.dumps(
            {
                "n_mels": int(mel_np.shape[0]),
                "n_frames": int(mel_np.shape[1]),
                "data": mel_np.reshape(-1).tolist(),
            }
        )
    )
    print(
        f"mel:         [{mel_np.shape[0]}, {mel_np.shape[1]}]  "
        f"min={mel_np.min():.6f}  max={mel_np.max():.6f}"
    )

    # 3. Manual greedy loop with per-step logits captured — same
    #    shape as trocr's fixture generator.  Whisper's decoder is
    #    the same input_ids + encoder_hidden_states architecture.
    model = WhisperForConditionalGeneration.from_pretrained(args.model)
    model.eval()

    with torch.no_grad():
        encoder_out = model.model.encoder(features)
    encoder_hidden = encoder_out.last_hidden_state  # [1, N, D]

    generation_config = model.generation_config
    decoder_start = int(generation_config.decoder_start_token_id)
    eos = int(generation_config.eos_token_id)
    pad = int(generation_config.pad_token_id) if generation_config.pad_token_id is not None else 0

    token_ids: list[int] = [decoder_start]
    per_step_last_logits: list[list[float]] = []
    vocab_size: int = 0
    with torch.no_grad():
        while len(token_ids) < args.max_tokens:
            input_ids = torch.tensor([token_ids])
            out = model(
                input_features=features,
                decoder_input_ids=input_ids,
                encoder_outputs=encoder_out,
            )
            logits = out.logits  # [1, seq_len, vocab_size]
            vocab_size = int(logits.shape[-1])
            last = logits[0, -1, :].detach().cpu().numpy().astype(np.float32)
            per_step_last_logits.append(last.tolist())
            next_tok = int(last.argmax())
            token_ids.append(next_tok)
            if next_tok == eos:
                break

    text = processor.batch_decode(
        torch.tensor([token_ids]), skip_special_tokens=True
    )[0]
    (args.out / "greedy_tokens.json").write_text(
        json.dumps(
            {
                "decoder_start_token_id": decoder_start,
                "eos_token_id": eos,
                "pad_token_id": pad,
                "max_length": int(args.max_tokens),
                "vocab_size": vocab_size,
                "tokens": token_ids,
                "text": text,
            }
        )
    )
    (args.out / "decoder_logits.json").write_text(
        json.dumps(
            {
                "vocab_size": vocab_size,
                "per_step_last_logits": per_step_last_logits,
            }
        )
    )
    print(f"tokens:      {len(token_ids)} total (decoder_start + {len(per_step_last_logits)} steps)")
    print(f"text:        {text!r}")

    print(
        f"\nFixture written to {args.out}.  Run the Rust test suite next:\n"
        f"  ./scripts/native-build.sh test -p whisper-transcribe-component --test reference_numerics"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
