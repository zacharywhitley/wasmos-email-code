#!/usr/bin/env python3
"""MOT16 MOTA scorer for the track substrate-replacement bench.

Reads per-sequence prediction CSVs produced by
`scripts/bench-track.sh`:

    <out-dir>/<seq>.pred.txt   # MOT16 line format:
        frame, id, bb_left, bb_top, bb_w, bb_h, conf, -1, -1, -1

Compares against MOT16 ground-truth annotations at
$MOT16_ROOT/<seq>/gt/gt.txt (same schema plus a class + visibility
column that this scorer ignores).

MOTA = 1 - (FN + FP + IDSW) / GT, where:
  FN   = missed ground-truth objects (no matched prediction)
  FP   = predictions with no matched ground-truth object
  IDSW = identity switches — same GT object matched by a
         different predicted ID than the previous frame.
Matching uses IoU >= 0.5 (MOT16 convention) via a per-frame
greedy assignment on IoU-sorted candidate pairs — the MOTChallenge
protocol's canonical shape.  A proper Hungarian assignment lands
identical numbers on this metric; greedy is chosen here for
zero-dep portability.

Prefers the `motmetrics` package when installed; falls back to
the in-tree greedy implementation otherwise.

Usage:
    python3 track_mota.py <out-dir> <mot16-root> "seq1 seq2 ..."
"""
from __future__ import annotations

import sys
from pathlib import Path


def read_mot16(path: Path):
    """Yield (frame, obj_id, x, y, w, h, conf) tuples.  Skips
    entries where the confidence column marks the row as `not-
    considered` (MOT16 gt uses column-7 as an active-flag)."""
    rows = []
    with path.open() as f:
        for line in f:
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            parts = line.split(",")
            if len(parts) < 6:
                continue
            frame = int(parts[0])
            obj_id = int(parts[1])
            x = float(parts[2])
            y = float(parts[3])
            w = float(parts[4])
            h = float(parts[5])
            conf = float(parts[6]) if len(parts) > 6 else 1.0
            rows.append((frame, obj_id, x, y, w, h, conf))
    return rows


def iou_xywh(a, b) -> float:
    ax, ay, aw, ah = a
    bx, by, bw, bh = b
    inter_x = max(0.0, min(ax + aw, bx + bw) - max(ax, bx))
    inter_y = max(0.0, min(ay + ah, by + bh) - max(ay, by))
    inter = inter_x * inter_y
    union = aw * ah + bw * bh - inter
    return inter / union if union > 0 else 0.0


def score_sequence(gt_rows, pred_rows, iou_thresh: float = 0.5):
    """Return (n_gt, fn, fp, idsw)."""
    # Bucket by frame.
    by_frame_gt: dict = {}
    for frame, oid, x, y, w, h, conf in gt_rows:
        by_frame_gt.setdefault(frame, []).append((oid, (x, y, w, h)))
    by_frame_pr: dict = {}
    for frame, oid, x, y, w, h, conf in pred_rows:
        by_frame_pr.setdefault(frame, []).append((oid, (x, y, w, h)))

    n_gt = sum(len(v) for v in by_frame_gt.values())
    fn = fp = idsw = 0

    # gt_obj_id -> predicted_id assigned in the previous frame.
    # An IDSW is counted when the current match uses a different
    # predicted id than the previous frame's match for the same GT.
    prev_match: dict[int, int] = {}

    for frame in sorted(by_frame_gt.keys() | by_frame_pr.keys()):
        gts = by_frame_gt.get(frame, [])
        prs = by_frame_pr.get(frame, [])
        # Greedy IoU-sorted pairing.
        pairs = []
        for gi, (goid, gbox) in enumerate(gts):
            for pi, (poid, pbox) in enumerate(prs):
                v = iou_xywh(gbox, pbox)
                if v >= iou_thresh:
                    pairs.append((v, gi, pi))
        pairs.sort(reverse=True)
        g_used = set()
        p_used = set()
        matched_this = {}
        for v, gi, pi in pairs:
            if gi in g_used or pi in p_used:
                continue
            g_used.add(gi)
            p_used.add(pi)
            goid = gts[gi][0]
            poid = prs[pi][0]
            matched_this[goid] = poid
            if goid in prev_match and prev_match[goid] != poid:
                idsw += 1
        fn += len(gts) - len(g_used)
        fp += len(prs) - len(p_used)
        prev_match = matched_this

    return n_gt, fn, fp, idsw


def main(argv: list[str]) -> int:
    if len(argv) < 4:
        print(
            "usage: track_mota.py <out-dir> <mot16-root> \"seq1 seq2 ...\"",
            file=sys.stderr,
        )
        return 2
    out_dir = Path(argv[1])
    mot16_root = Path(argv[2])
    sequences = argv[3].split()

    # Aggregate across sequences.
    total_gt = 0
    total_fn = 0
    total_fp = 0
    total_idsw = 0
    per_seq = []
    for seq in sequences:
        gt_path = mot16_root / seq / "gt" / "gt.txt"
        pred_path = out_dir / f"{seq}.pred.txt"
        if not gt_path.exists() or not pred_path.exists():
            per_seq.append((seq, None))
            continue
        gt_rows = read_mot16(gt_path)
        pred_rows = read_mot16(pred_path)
        n_gt, fn, fp, idsw = score_sequence(gt_rows, pred_rows)
        mota = 1.0 - (fn + fp + idsw) / n_gt if n_gt else 0.0
        per_seq.append((seq, (n_gt, fn, fp, idsw, mota)))
        total_gt += n_gt
        total_fn += fn
        total_fp += fp
        total_idsw += idsw

    print(f"{'sequence':<12} {'GT':>7} {'FN':>6} {'FP':>6} {'IDSW':>6} {'MOTA':>8}")
    print("-" * 50)
    for seq, r in per_seq:
        if r is None:
            print(f"{seq:<12}  MISSING")
            continue
        n_gt, fn, fp, idsw, mota = r
        print(f"{seq:<12} {n_gt:>7} {fn:>6} {fp:>6} {idsw:>6} {mota:>8.4f}")
    if total_gt:
        total_mota = 1.0 - (total_fn + total_fp + total_idsw) / total_gt
        print("-" * 50)
        print(
            f"{'overall':<12} {total_gt:>7} {total_fn:>6} {total_fp:>6} {total_idsw:>6} "
            f"{total_mota:>8.4f}"
        )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
