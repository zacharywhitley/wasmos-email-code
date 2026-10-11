#!/usr/bin/env python3
"""Compute the reference GLiNER prediction fixture.

Runs the same input the Rust component's tests will hit through the
canonical Python `gliner` package and writes the expected spans to
`crates/gliner-component/tests/fixtures/reference_gliner.json`.

Mirrors crates/embed-component/scripts/compute_embed_reference.py. Same
discipline: the pytorch-native path IS the ground truth; the shipped
INT8-quantized ONNX + Rust decoder must match it (span boundaries
exactly, scores within tolerance).

Run after fetch_and_export_model.sh has staged the model dir:

    python3 crates/gliner-component/scripts/compute_gliner_reference.py

Environment variables:
    GLINER_MODEL_DIR — where the model was staged
                       (default: $HOME/git/cognition-models/gliner-multitask-v1.0)
    GLINER_MODEL_ID  — HF repo id, only used to record provenance in the
                       fixture (default: knowledgator/gliner-multitask-v1.0)
"""
import json
import os
import sys
from pathlib import Path

MODEL_ID = os.environ.get("GLINER_MODEL_ID", "knowledgator/gliner-multitask-v1.0")
MODEL_DIR = os.environ.get(
    "GLINER_MODEL_DIR",
    os.path.expanduser("~/git/cognition-models/gliner-multitask-v1.0"),
)

# The reference input is chosen to exercise every entity type
# gliner-multitask-v1.0 handles well on its published evals — a short
# sentence with unambiguous person / organization / location / date
# spans, low tokenizer variance.
REFERENCE_TEXT = "Bill Gates founded Microsoft in Albuquerque in 1975."
REFERENCE_LABELS = ["person", "organization", "location", "date"]
REFERENCE_THRESHOLD = 0.5

try:
    from gliner import GLiNER
except ImportError:
    sys.stderr.write("gliner not installed — pip install gliner\n")
    sys.exit(1)

print(f"loading {MODEL_ID} from {MODEL_DIR}...")
model = GLiNER.from_pretrained(MODEL_DIR, load_tokenizer=True)

print(f"predicting on: {REFERENCE_TEXT!r}")
predictions = model.predict_entities(
    REFERENCE_TEXT, REFERENCE_LABELS, threshold=REFERENCE_THRESHOLD
)

# gliner returns list[dict] with keys: start, end, text, label, score
# Convert to the fixture schema (drop `text` — recomputable from the
# other fields, kept out to avoid quoting concerns).
spans = []
for p in predictions:
    spans.append({
        "start": int(p["start"]),
        "end": int(p["end"]),
        "label": str(p["label"]),
        "score": float(p["score"]),
    })

fixture = {
    "model_id": MODEL_ID,
    "text": REFERENCE_TEXT,
    "labels": REFERENCE_LABELS,
    "threshold": REFERENCE_THRESHOLD,
    "spans": spans,
}

out_path = Path(__file__).resolve().parent.parent / "tests" / "fixtures" / "reference_gliner.json"
out_path.parent.mkdir(parents=True, exist_ok=True)
out_path.write_text(json.dumps(fixture, indent=2) + "\n")
print(f"wrote {out_path.relative_to(Path.cwd())}")
print(f"  spans: {len(spans)}")
for s in spans:
    frag = REFERENCE_TEXT[s["start"]:s["end"]]
    print(f"    {s['start']:>3}-{s['end']:<3}  {s['label']:<12}  {s['score']:.4f}  {frag!r}")
