#!/usr/bin/env python3
"""
Milestone 11 (revised) reference-embedding generator for
nomic-embed-text-v1.5.

Runs `sentence-transformers/nomic-ai/nomic-embed-text-v1.5` on the
task-prefixed fixed input
`"search_document: The quick brown fox jumps over the lazy dog."`
and writes the 768-dim L2-normalised f32 vector to
`crates/embed-component/tests/fixtures/reference_embedding.json`.

The JSON file IS committed — it's the ground truth the
`embed-component-wasmos-linked` e2e test tolerances the wasm-side
pipeline against (cosine >= 0.9999). Regenerate only when
consciously bumping the reference (e.g. a new model or a documented
sentence-transformers version bump). The retired
`embed-component-wasmos-host` used to consume the same fixture
before the Q3 dep-discipline revisit.

Usage:
    python3 crates/embed-component/scripts/compute_embed_reference.py

Dependencies (install into a private venv or `pip install --user`):
    pip install sentence-transformers einops

Nomic-embed-text-v1.5 uses mean-pool with attention mask (see
nomic-ai/nomic-embed-text-v1.5's 1_Pooling/config.json:
`pooling_mode_mean_tokens: true`), which `sentence-transformers`
picks up automatically when loading the model by its HF ID. The
task-prefix stitching happens BEFORE tokenization in both the
Python reference and the wasm-side pipeline, and the tokenizer sees
the prefix as regular content tokens.
"""

from __future__ import annotations

import json
import os
import pathlib
import sys

REFERENCE_TEXT = "The quick brown fox jumps over the lazy dog."
TASK = "document"
TASK_PREFIX = "search_document: "
MODEL_ID = "nomic-ai/nomic-embed-text-v1.5"
EXPECTED_DIM = 768


def main() -> int:
    try:
        from sentence_transformers import SentenceTransformer
    except ImportError:
        print(
            "sentence-transformers is not installed; "
            "run `pip install sentence-transformers einops`",
            file=sys.stderr,
        )
        return 1

    # trust_remote_code=True is required by nomic — the model card ships
    # a custom `modeling_hf_nomic_bert.py` that Hugging Face declines to
    # load without opt-in. The trust boundary here is the pinned model
    # ID; if that ever needs to change, review the code in the model
    # repo first.
    model = SentenceTransformer(MODEL_ID, trust_remote_code=True)
    prefixed = TASK_PREFIX + REFERENCE_TEXT
    # `normalize_embeddings=True` reproduces the L2-normalised output
    # the WIT `embed()` contract promises. The wasm-side pipeline
    # normalises inside `pool::mean_pool_normalise`, so both sides
    # match up to floating-point drift.
    vec = model.encode(prefixed, normalize_embeddings=True)
    assert len(vec) == EXPECTED_DIM, f"expected {EXPECTED_DIM}, got {len(vec)}"

    fixture_dir = (
        pathlib.Path(__file__).resolve().parent.parent / "tests" / "fixtures"
    )
    fixture_dir.mkdir(parents=True, exist_ok=True)
    out = fixture_dir / "reference_embedding.json"

    payload = {
        "model_id": MODEL_ID,
        "text": REFERENCE_TEXT,
        "task": TASK,
        "task_prefix": TASK_PREFIX,
        "dim": EXPECTED_DIM,
        # Round-tripping through Python floats: json.dumps on numpy
        # arrays would need .tolist(); we call it explicitly for
        # clarity.
        "vector": [float(x) for x in vec],
    }
    out.write_text(json.dumps(payload, indent=2))
    print(f"wrote {out} ({os.path.getsize(out)} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
