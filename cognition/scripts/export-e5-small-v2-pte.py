#!/usr/bin/env python3
"""Hand-written torch.export → executorch recipe for e5-small-v2's
encoder path — produces a .pte that emits last_hidden_state
([1, seq_len, 384] fp32), matching the ORT/LiteRT embed lanes'
output shape.

Replaces the optimum-cli-based scripts/export-e5-small-v2-pte.sh
path because optimum-executorch's --task fill-mask exports the MLM
head ([1, seq_len, 30522] logits) instead of the encoder output.
Feature-extraction is not among optimum-executorch v1.1.0's task
recipes, so we hand-write the recipe.

## Prereq

    python3 -m pip install --user 'optimum-executorch'  # brings executorch + transformers
    python3 -m pip install --user 'tokenizers'

## Usage

    python3 scripts/export-e5-small-v2-pte.py \\
        ~/git/cognition-models/e5-small-v2/model.pte

Verified 2026-08-29: 133 MB output; 3 int64 inputs (input_ids,
attention_mask, token_type_ids) at fixed [1, 128]; 1 fp32 output
at [1, 128, 384] = last_hidden_state.

Fixed seq_len=128 matches the LiteRT embed lane's convention
(scripts/export-e5-small-v2-tflite.sh --overwrite_input_shape 1,128
+ scripts/tokenize-e5-small.py --pad-to=128).
"""
from __future__ import annotations

import argparse
import sys
from pathlib import Path


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("out_path", type=Path, help="Output .pte path")
    p.add_argument("--seq-len", type=int, default=128,
                   help="Fixed sequence length (matches tokenize --pad-to)")
    p.add_argument("--model", type=str, default="intfloat/e5-small-v2",
                   help="HuggingFace model id or local path")
    args = p.parse_args()

    args.out_path.parent.mkdir(parents=True, exist_ok=True)

    print(f">>> loading {args.model} (encoder only)")
    import torch
    from transformers import AutoModel

    model = AutoModel.from_pretrained(args.model).eval()

    class Encoder(torch.nn.Module):
        """Wrap AutoModel so torch.export sees a tuple-returning forward
        (not a dataclass with dynamic keys)."""

        def __init__(self, m):
            super().__init__()
            self.m = m

        def forward(self, input_ids, attention_mask, token_type_ids):
            out = self.m(
                input_ids=input_ids,
                attention_mask=attention_mask,
                token_type_ids=token_type_ids,
            )
            return (out.last_hidden_state,)

    wrapped = Encoder(model).eval()

    example = (
        torch.zeros(1, args.seq_len, dtype=torch.long),
        torch.ones(1, args.seq_len, dtype=torch.long),
        torch.zeros(1, args.seq_len, dtype=torch.long),
    )

    print(">>> torch.export")
    exported = torch.export.export(wrapped, example, strict=True)

    print(">>> to_edge_transform_and_lower(XnnpackPartitioner())")
    try:
        from executorch.exir import to_edge_transform_and_lower
        from executorch.backends.xnnpack.partition.xnnpack_partitioner import XnnpackPartitioner
    except ImportError as e:
        print(f"ERR: executorch import failed — {e}", file=sys.stderr)
        print("hint: python3 -m pip install --user optimum-executorch", file=sys.stderr)
        return 1

    edge = to_edge_transform_and_lower(exported, partitioner=[XnnpackPartitioner()])
    et = edge.to_executorch()

    with open(args.out_path, "wb") as f:
        f.write(et.buffer)
    size = args.out_path.stat().st_size
    print(f">>> wrote {args.out_path} ({size} bytes)")

    print(">>> sanity: loading via executorch.runtime")
    from executorch.runtime import Runtime
    rt = Runtime.get()
    program = rt.load_program(str(args.out_path))
    method = program.load_method("forward")
    print(f"    methods: {sorted(program.method_names)}")
    print(f"    forward: {method.metadata}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
