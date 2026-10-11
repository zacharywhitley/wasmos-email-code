#!/usr/bin/env python3
"""
Milestone 12 reference-embedding generator for intfloat/e5-small-v2.

Runs `sentence-transformers/intfloat/e5-small-v2` on the task-prefixed
fixed input `"query: The quick brown fox jumps over the lazy dog."`
and writes the 384-dim L2-normalised f32 vector to
`crates/embed-e5-component/tests/fixtures/reference_embedding.json`.

The JSON file IS committed — it's the ground truth the
`embed-e5-component-wasmos-linked` e2e test tolerances the wasm-side
pipeline against (cosine >= 0.9999). Regenerate only when consciously
bumping the reference (e.g. a new model or a documented
sentence-transformers version bump). The retired
`embed-e5-component-wasmos-host` used to consume the same fixture
before the Q3 dep-discipline revisit.

Usage:
    python3 crates/embed-e5-component/scripts/compute_embed_reference.py

Dependencies (install into a private venv or `pip install --user`):
    pip install sentence-transformers

E5-small-v2 uses mean-pool with attention mask (see
intfloat/e5-small-v2's 1_Pooling/config.json:
`pooling_mode_mean_tokens: true`), which `sentence-transformers`
picks up automatically when loading the model by its HF ID. The
task-prefix stitching happens BEFORE tokenization in both the Python
reference and the wasm-side pipeline, and the tokenizer sees the
prefix as regular content tokens.

Note the prefix mapping vs. M11: e5 uses `query: ` where nomic used
`search_query: `; e5 uses `passage: ` where nomic used
`search_document: `. E5 was NOT trained on classification/clustering
tasks — the M12 component returns Unsupported for those.
"""

from __future__ import annotations

import json
import os
import pathlib
import sys

REFERENCE_TEXT = "The quick brown fox jumps over the lazy dog."
# Use the `query:` prefix per the plan — e5's convention differs from
# nomic's `search_document:`, so the prefix mapping is the load-bearing
# part of the M12 numerical gate. See docs/milestone-12-plan.md context
# ("Reference input: pangram unchanged from M11 with `query:` prefix").
TASK = "query"
TASK_PREFIX = "query: "
MODEL_ID = "intfloat/e5-small-v2"
EXPECTED_DIM = 384


def main() -> int:
    try:
        from sentence_transformers import SentenceTransformer
    except ImportError:
        print(
            "sentence-transformers is not installed; "
            "run `pip install sentence-transformers`",
            file=sys.stderr,
        )
        return 1

    model = SentenceTransformer(MODEL_ID)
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
