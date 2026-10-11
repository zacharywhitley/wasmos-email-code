#!/usr/bin/env python3
"""Tokenize a text string via e5-small-v2's tokenizer.json and emit
raw int64 `.bin` files for wasi-nn-embed-smoke to read at runtime.

Usage:
    python3 scripts/tokenize-e5-small.py \\
        "your input text here" \\
        ~/git/cognition-models/e5-small-v2 \\
        /tmp/e5-small-fixture-dir

Writes:
    <fixture-dir>/input_ids.bin
    <fixture-dir>/attention_mask.bin
    <fixture-dir>/token_type_ids.bin

Each file is a raw little-endian int64 array — wasi-nn-embed-smoke
reads `len(input_ids.bin) / 8` as the sequence length.

Prereq: `pip install tokenizers` (HuggingFace tokenizers wheel).
"""

from __future__ import annotations
import argparse
import struct
import sys
from pathlib import Path


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("text", type=str, help="Text to tokenize")
    p.add_argument("model_dir", type=Path, help="e5-small-v2 dir containing tokenizer.json")
    p.add_argument("out_dir", type=Path, help="Fixture output directory")
    p.add_argument("--max-length", type=int, default=128, help="Max sequence length")
    p.add_argument("--pad-to", type=int, default=0,
                   help="Pad to a fixed length (0=disabled). "
                        "Required for LiteRT lane whose .tflite has "
                        "static [1,N] shape; ORT lane runs variable-length.")
    args = p.parse_args()

    tokenizer_json = args.model_dir / "tokenizer.json"
    if not tokenizer_json.exists():
        print(f"ERR: {tokenizer_json} missing", file=sys.stderr)
        return 1

    from tokenizers import Tokenizer

    tok = Tokenizer.from_file(str(tokenizer_json))
    # e5 expects "query: " or "passage: " prefix per the model card;
    # we don't force it here — caller can pass the prefix in the text.
    enc = tok.encode(args.text)

    ids = enc.ids[: args.max_length]
    mask = enc.attention_mask[: args.max_length]
    # e5-small-v2's tokenizer.json omits token_type_ids in output; the
    # ONNX model still expects the input, all zeros for a single
    # sentence.
    ttids = [0] * len(ids)

    if args.pad_to > 0:
        pad_len = args.pad_to - len(ids)
        if pad_len < 0:
            print(f"ERR: input has {len(ids)} tokens, --pad-to={args.pad_to} is smaller", file=sys.stderr)
            return 1
        if pad_len > 0:
            # Pad token id = 0 for e5 (verified against tokenizer.json vocab).
            ids = ids + [0] * pad_len
            mask = mask + [0] * pad_len
            ttids = ttids + [0] * pad_len

    print(f"tokens: {len(ids)}")
    if len(ids) <= 20:
        print(f"ids: {ids}")

    args.out_dir.mkdir(parents=True, exist_ok=True)

    def dump_i64(path: Path, values):
        with open(path, "wb") as f:
            for v in values:
                f.write(struct.pack("<q", v))

    dump_i64(args.out_dir / "input_ids.bin", ids)
    dump_i64(args.out_dir / "attention_mask.bin", mask)
    dump_i64(args.out_dir / "token_type_ids.bin", ttids)
    print(f"wrote {args.out_dir}/{{input_ids,attention_mask,token_type_ids}}.bin")
    return 0


if __name__ == "__main__":
    sys.exit(main())
