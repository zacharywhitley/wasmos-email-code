#!/usr/bin/env python3
"""
Produce numerics-validation fixtures for `trocr-recognize-component`.

Reads a TrOCR (or Donut / Nougat) bundle + a test image, drives HF's
`TrOCRProcessor` and `VisionEncoderDecoderModel` end-to-end, and emits
three JSON files the Rust test suite (`tests/reference_numerics.rs`)
loads back to assert byte-exact numerics against the composed
component's output.

Fixtures produced under `<out-dir>/`:

  input_image.png              (the source image passed to the guest)
  preprocess.json              {"shape": [1, 3, H, W], "pixel_values": [...]}
  encoder_output.json          {"shape": [1, N, D], "hidden_states": [...]}
  greedy_tokens.json           {"decoder_start_token_id": ..., "eos_token_id": ...,
                                "tokens": [<generated ids>], "text": "<detokenized>"}

The Rust test loads these three, runs each stage of the pipeline
against the same input, and asserts:

  * preprocess::run(input_image, format=PNG, cfg=<parsed from bundle>)
    produces `pixel_values` equal (within tolerance) to `preprocess.json`.
  * If a MockDecoderStep is fed pre-recorded logits for each step,
    `decoder::greedy_decode(...)` emits the same token sequence as
    `greedy_tokens.json`.

That splits the failure modes: preprocess numerics vs. loop logic vs.
detokenize path.  Each fixture is a stable byte artifact once produced.

USAGE
-----

  pip install torch transformers pillow numpy
  python compute_reference.py \\
      --model microsoft/trocr-base-printed \\
      --image path/to/receipt.png \\
      --out ../tests/fixtures/trocr-base-printed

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
extra installed — you already used the workspace's Xet path once;
don't pay the tax twice.

Typical local-path flow:

  # Step 1 — one-time Xet-aware fetch into a local snapshot dir.
  cognition-hf fetch <card-dir> --into /tmp/hf-cache/microsoft-trocr-base-printed --exec

  # Step 2 — point this script at the local snapshot.
  python compute_reference.py \\
      --model /tmp/hf-cache/microsoft-trocr-base-printed \\
      --image path/to/receipt.png \\
      --out ../tests/fixtures/trocr-base-printed

The Python side is deliberately kept minimal — no CLI framework, no
argparse tricks, just enough to produce a stable fixture.  Same
discipline as `whisper-transcribe-component/scripts/compute_reference.py`.
"""

import argparse
import json
import os
import sys
from pathlib import Path


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--model",
        required=True,
        help="HF repo id (microsoft/trocr-base-printed, etc.) OR a local "
        "directory containing an already-downloaded HF snapshot.  Passed "
        "straight to TrOCRProcessor.from_pretrained + "
        "VisionEncoderDecoderModel.from_pretrained — both accept either "
        "shape.  Prefer a local dir when you've already run "
        "`cognition-hf fetch --into <dir> --exec` (Xet-aware transport); "
        "that skips a redundant download AND sidesteps the "
        "huggingface_hub[xet] extra requirement.",
    )
    parser.add_argument(
        "--image",
        required=True,
        type=Path,
        help="Path to a PNG / JPEG the fixture pipeline reads.  Copied verbatim "
        "into <out-dir>/input_image.png so the Rust side reads the exact same bytes.",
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
        default=20,
        help="Cap on decoder loop length — matches the TrOCR-base "
        "generation_config.json default.  Bump for Donut / Nougat.",
    )
    args = parser.parse_args()

    # Detect whether --model is a local dir vs an HF repo id so we
    # can name the mode in the startup print.  HF's from_pretrained
    # accepts both without branching but a clear mode message keeps
    # the "am I re-downloading?" question answered up-front.
    model_arg = args.model
    model_is_local = Path(model_arg).is_dir()

    try:
        import numpy as np
        import torch
        from PIL import Image
        from transformers import TrOCRProcessor, VisionEncoderDecoderModel
    except ImportError as e:
        print(
            f"missing dependency: {e}.  Install via `pip install torch "
            "transformers pillow numpy` and rerun.",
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

    # 1. Copy the input image verbatim so the Rust side reads the
    #    exact same bytes (avoids re-encoding drift).
    with args.image.open("rb") as src:
        payload = src.read()
    (args.out / "input_image.png").write_bytes(payload)

    # 1b. Copy the source bundle's preprocessor_config.json verbatim
    #     so the Rust harness reads the same resample kernel + size +
    #     mean/std the Python side used.  Discovered 2026-09-24
    #     during trocr-small-printed validation: DeiT-based variants
    #     declare `resample: 3` (BICUBIC), ViT-based variants declare
    #     `resample: 2` (BILINEAR) or omit the field; a Rust-side
    #     hardcode to Bilinear would silently disagree on the DeiT
    #     case.  Only meaningful when `--model` is a local directory
    #     — the HF-repo-id path can't reliably locate the file
    #     alongside cached blobs, so operators using the repo-id
    #     shape fall back to the harness's shape-based inference.
    if model_is_local:
        src_preproc = Path(model_arg) / "preprocessor_config.json"
        if src_preproc.exists():
            (args.out / "preprocessor_config.json").write_bytes(
                src_preproc.read_bytes()
            )

    # 2. Preprocess through HF's processor.  This is the same
    #    ViTImageProcessor pipeline the Rust preprocess module
    #    implements — stretch-resize bilinear → rescale → normalize →
    #    HWC → CHW → batch dim of 1.
    processor = TrOCRProcessor.from_pretrained(args.model)
    image = Image.open(args.image).convert("RGB")
    pixel_values = processor(images=image, return_tensors="pt").pixel_values

    # ↓ actual model load happens further down; both processor and
    #   model.from_pretrained calls need explicit `use_safetensors=False`
    #   for bundles that only ship `pytorch_model.bin` (transformers 5.0
    #   defaults to safetensors-required).  Detected below via file
    #   presence when the argument is a local dir.
    pv_np = pixel_values.detach().cpu().numpy()  # shape [1, 3, H, W]
    (args.out / "preprocess.json").write_text(
        json.dumps(
            {
                "shape": list(pv_np.shape),
                "pixel_values": pv_np.reshape(-1).tolist(),
            }
        )
    )
    print(
        f"preprocess:  shape={list(pv_np.shape)}  "
        f"min={pv_np.min():.6f}  max={pv_np.max():.6f}"
    )

    # 3. Encoder pass — emits `encoder_hidden_states` the decoder
    #    is conditioned on.  Cached so the Rust test can drive the
    #    decoder loop without loading the encoder ONNX itself.
    # Prefer safetensors when the snapshot ships them; some older
    # trocr-* bundles ship only pytorch_model.bin (transformers 5.0
    # defaults to safetensors-required and errors on missing
    # model.safetensors — pass use_safetensors=False explicitly).
    use_safetensors = True
    if model_is_local:
        st_path = Path(model_arg) / "model.safetensors"
        if not st_path.exists():
            use_safetensors = False
    model = VisionEncoderDecoderModel.from_pretrained(
        args.model, use_safetensors=use_safetensors
    )
    model.eval()
    with torch.no_grad():
        encoder_out = model.encoder(pixel_values=pixel_values)
    hidden = encoder_out.last_hidden_state.detach().cpu().numpy()  # [1, N, D]
    (args.out / "encoder_output.json").write_text(
        json.dumps(
            {
                "shape": list(hidden.shape),
                "hidden_states": hidden.reshape(-1).tolist(),
            }
        )
    )
    print(
        f"encoder:     shape={list(hidden.shape)}  "
        f"min={hidden.min():.6f}  max={hidden.max():.6f}"
    )

    # 4. Manual greedy loop — same shape the Rust
    #    `cognition-greedy-decoder` implements.  We iterate by hand
    #    (rather than call `model.generate`) so the Rust test can
    #    replay the per-step logits and prove its argmax + EOS-
    #    termination logic against real model output.  Explicit
    #    manual loop also defeats HF's beam-search default (TrOCR-base
    #    ships `num_beams: 4` in generation_config.json).
    generation_config = model.generation_config
    decoder_start = int(generation_config.decoder_start_token_id)
    eos = int(generation_config.eos_token_id)
    pad = int(generation_config.pad_token_id)
    max_length = args.max_tokens

    token_ids: list[int] = [decoder_start]
    per_step_last_logits: list[list[float]] = []
    vocab_size: int = 0
    with torch.no_grad():
        while len(token_ids) < max_length:
            input_ids = torch.tensor([token_ids])
            out = model(pixel_values=pixel_values, decoder_input_ids=input_ids)
            logits = out.logits  # shape [1, seq_len, vocab_size]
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
                "max_length": int(max_length),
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
                # `per_step_last_logits[k]` are the last-position
                # logits after the model saw `token_ids[:k+1]` as
                # input; `argmax(per_step_last_logits[k])` == the
                # token that was appended in step k+1.
                "per_step_last_logits": per_step_last_logits,
            }
        )
    )
    print(f"tokens:      {token_ids}")
    print(f"text:        {text!r}")
    print(f"decoder steps recorded: {len(per_step_last_logits)}  vocab={vocab_size}")

    print(
        f"\nFixture written to {args.out}.  Run the Rust test suite next:\n"
        f"  ./scripts/native-build.sh test -p trocr-recognize-component --test reference_numerics"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
