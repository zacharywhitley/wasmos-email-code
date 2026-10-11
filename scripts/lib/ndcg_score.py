#!/usr/bin/env python3
"""nDCG@10 scorer for the embed-quantization retrieval-quality test.

Reads per-precision embedding directories produced by
`scripts/bench-embed-ndcg.sh`:

    <out-dir>/<precision>/doc-<i>.json
    <out-dir>/<precision>/query-<j>.json
    <out-dir>/relevance.json    # { "0": [doc_i, ...], ... }

For each precision, ranks docs by cosine similarity to each
query, computes DCG@10, normalizes against the ideal DCG (all
relevant docs at the top), and prints nDCG@10 per query + mean
across queries.

Compares to the highest-precision reference (first in the passed
precision list — typically `fp32` when opted in, else
`quantized`) so retrievals-quality regression from quantization
is visible directly.

Usage:
    python3 ndcg_score.py <out-dir> "precision-list-space-sep"

Emits one line per precision + a delta-to-reference summary.
"""
from __future__ import annotations

import json
import math
import sys
from pathlib import Path


def load_vec(path: Path) -> list[float]:
    with open(path) as f:
        return json.load(f)["vector"]


def cos(a: list[float], b: list[float]) -> float:
    dot = sum(x * y for x, y in zip(a, b))
    na = math.sqrt(sum(x * x for x in a))
    nb = math.sqrt(sum(y * y for y in b))
    return dot / (na * nb) if na and nb else 0.0


def dcg(rels: list[int], k: int) -> float:
    """DCG@k: sum of rel_i / log2(i + 2) for i in 0..k."""
    return sum(r / math.log2(i + 2) for i, r in enumerate(rels[:k]))


def ndcg_at_k(ranked_rels: list[int], k: int) -> float:
    """nDCG@k. ranked_rels is the relevance labels in ranking order."""
    ideal = sorted(ranked_rels, reverse=True)
    dcg_v = dcg(ranked_rels, k)
    idcg_v = dcg(ideal, k)
    return dcg_v / idcg_v if idcg_v > 0 else 0.0


def score_precision(
    prec_dir: Path, relevance: dict, k: int, graded: bool
) -> tuple[list[float], float]:
    """Returns (per-query nDCG@k, mean nDCG@k).

    When `graded` is True, `relevance` maps query-id → {doc-id: grade}.
    Otherwise `relevance` maps query-id → list[doc-id] (binary).
    """
    # Enumerate docs + queries.
    doc_files = sorted(prec_dir.glob("doc-*.json"), key=lambda p: int(p.stem.split("-")[1]))
    query_files = sorted(prec_dir.glob("query-*.json"), key=lambda p: int(p.stem.split("-")[1]))
    docs = [load_vec(p) for p in doc_files]
    queries = [load_vec(p) for p in query_files]

    per_query = []
    for qi, qvec in enumerate(queries):
        raw = relevance.get(str(qi), [] if not graded else {})
        if graded:
            # Map {doc_idx: grade} → grade lookup fn
            grade_of = {int(k2): int(v) for k2, v in raw.items()}
            grade = lambda di: grade_of.get(di, 0)
        else:
            rel_set = set(raw)
            grade = lambda di: 1 if di in rel_set else 0
        # Rank docs by cosine similarity to query
        scored = sorted(
            [(cos(qvec, d), di) for di, d in enumerate(docs)],
            key=lambda x: -x[0],
        )
        ranked_rels = [grade(di) for _, di in scored]
        per_query.append(ndcg_at_k(ranked_rels, k))
    mean = sum(per_query) / len(per_query) if per_query else 0.0
    return per_query, mean


def main(argv: list[str]) -> int:
    if len(argv) < 3:
        print("usage: ndcg_score.py <out-dir> \"prec1 prec2 ...\" [--graded]", file=sys.stderr)
        return 2
    out_dir = Path(argv[1])
    precisions = argv[2].split()
    graded = "--graded" in argv[3:]
    rel_path = out_dir / "relevance.json"
    if not rel_path.exists():
        print(f"error: {rel_path} not found (bench-embed-ndcg.sh writes it)", file=sys.stderr)
        return 2
    relevance = json.loads(rel_path.read_text())

    k = 10  # nDCG@10 — the standard BEIR figure
    print(f"nDCG@{k} across {len(precisions)} precision(s)")
    print()

    results: dict[str, tuple[list[float], float]] = {}
    for prec in precisions:
        prec_dir = out_dir / prec
        if not prec_dir.exists():
            print(f"skip {prec}: {prec_dir} not populated")
            continue
        per_q, mean = score_precision(prec_dir, relevance, k, graded)
        results[prec] = (per_q, mean)

    if not results:
        print("no precisions scored — nothing to report", file=sys.stderr)
        return 1

    # Header
    reference = list(results.keys())[0]
    print(f"reference: {reference} (deltas measured against it)")
    print()
    ncols = len(results.get(reference, ([], 0))[0])
    hdr = f"{'precision':<12}" + "".join(f" q{i}     " for i in range(ncols)) + " mean   Δ vs ref"
    print(hdr)
    print("-" * len(hdr))
    ref_mean = results[reference][1]
    for prec, (per_q, mean) in results.items():
        row = f"{prec:<12}"
        for v in per_q:
            row += f" {v:.4f}"
        delta = mean - ref_mean
        pct = (delta / ref_mean * 100) if ref_mean else 0
        row += f" {mean:.4f}"
        if prec == reference:
            row += f" —"
        else:
            row += f"  {delta:+.4f} ({pct:+.2f}%)"
        print(row)
    print()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
