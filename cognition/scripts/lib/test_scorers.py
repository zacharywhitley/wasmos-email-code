#!/usr/bin/env python3
"""Golden-value unit tests for the bench metric scorers.

Runs pure-Python tests unconditionally + numpy/PIL-gated tests
when those libraries are available.  Consumed by CI + by an
operator running `python3 scripts/lib/test_scorers.py` after
editing any of the four scorer modules.

Coverage:
  * `track_mota.py`   — iou_xywh + score_sequence
  * `segment_map.py`  — decode_coco_rle_counts
  * `depth_rmse.py`   — decode_prediction (base64 f32)
  * `flow_epe.py`     — decode_prediction (base64 f32 pairs)
"""
from __future__ import annotations

import base64
import struct
import sys
import unittest
from pathlib import Path

# Make the scorers importable.
sys.path.insert(0, str(Path(__file__).parent))
import depth_rmse  # noqa: E402
import flow_epe  # noqa: E402
import segment_map  # noqa: E402
import track_mota  # noqa: E402


# ── track_mota ────────────────────────────────────────────────

class TestTrackMota(unittest.TestCase):
    def test_iou_xywh_identical_boxes_is_1(self):
        b = (10.0, 10.0, 20.0, 20.0)
        self.assertAlmostEqual(track_mota.iou_xywh(b, b), 1.0)

    def test_iou_xywh_disjoint_is_0(self):
        a = (0.0, 0.0, 10.0, 10.0)
        b = (100.0, 100.0, 10.0, 10.0)
        self.assertAlmostEqual(track_mota.iou_xywh(a, b), 0.0)

    def test_iou_xywh_half_overlap(self):
        # Two 10x10 boxes overlapping half in x.
        a = (0.0, 0.0, 10.0, 10.0)
        b = (5.0, 0.0, 10.0, 10.0)
        # intersection = 5x10 = 50; union = 100 + 100 - 50 = 150
        self.assertAlmostEqual(track_mota.iou_xywh(a, b), 50.0 / 150.0)

    def test_score_sequence_perfect_match(self):
        # Two identical frames of two objects each.
        gt = [
            (1, 1, 10.0, 10.0, 20.0, 20.0, 1.0),
            (1, 2, 50.0, 50.0, 20.0, 20.0, 1.0),
            (2, 1, 10.0, 10.0, 20.0, 20.0, 1.0),
            (2, 2, 50.0, 50.0, 20.0, 20.0, 1.0),
        ]
        # Same tracks with different predicted ids — MOTA still 1.0
        # because ID assignment is per-frame greedy.
        pred = [
            (1, 101, 10.0, 10.0, 20.0, 20.0, 0.9),
            (1, 102, 50.0, 50.0, 20.0, 20.0, 0.9),
            (2, 101, 10.0, 10.0, 20.0, 20.0, 0.9),
            (2, 102, 50.0, 50.0, 20.0, 20.0, 0.9),
        ]
        n_gt, fn_, fp_, idsw = track_mota.score_sequence(gt, pred)
        self.assertEqual(n_gt, 4)
        self.assertEqual(fn_, 0)
        self.assertEqual(fp_, 0)
        self.assertEqual(idsw, 0)

    def test_score_sequence_single_idsw(self):
        # Two frames; obj 2's predicted id flips in frame 2.
        gt = [
            (1, 1, 10.0, 10.0, 20.0, 20.0, 1.0),
            (1, 2, 50.0, 50.0, 20.0, 20.0, 1.0),
            (2, 1, 10.0, 10.0, 20.0, 20.0, 1.0),
            (2, 2, 50.0, 50.0, 20.0, 20.0, 1.0),
        ]
        pred = [
            (1, 101, 10.0, 10.0, 20.0, 20.0, 0.9),
            (1, 102, 50.0, 50.0, 20.0, 20.0, 0.9),
            (2, 101, 10.0, 10.0, 20.0, 20.0, 0.9),
            (2, 999, 50.0, 50.0, 20.0, 20.0, 0.9),  # new id!
        ]
        n_gt, fn_, fp_, idsw = track_mota.score_sequence(gt, pred)
        self.assertEqual(n_gt, 4)
        self.assertEqual(idsw, 1)
        # MOTA = 1 - (0 + 0 + 1) / 4 = 0.75

    def test_score_sequence_missed_gt_counts_as_fn(self):
        gt = [(1, 1, 0.0, 0.0, 10.0, 10.0, 1.0)]
        pred: list = []
        n_gt, fn_, fp_, _ = track_mota.score_sequence(gt, pred)
        self.assertEqual(n_gt, 1)
        self.assertEqual(fn_, 1)

    def test_score_sequence_extra_pred_counts_as_fp(self):
        gt: list = []
        pred = [(1, 101, 0.0, 0.0, 10.0, 10.0, 0.9)]
        n_gt, _, fp_, _ = track_mota.score_sequence(gt, pred)
        self.assertEqual(n_gt, 0)
        self.assertEqual(fp_, 1)


# ── segment_map ───────────────────────────────────────────────

class TestSegmentMap(unittest.TestCase):
    def test_decode_coco_rle_empty_bytes(self):
        self.assertEqual(segment_map.decode_coco_rle_counts(b""), [])

    def test_decode_coco_rle_single_count(self):
        # A single u32 LE count.
        bytes_ = (16).to_bytes(4, "little")
        self.assertEqual(segment_map.decode_coco_rle_counts(bytes_), [16])

    def test_decode_coco_rle_multiple_counts(self):
        # Three u32 LE counts: 0, 1, 3.
        bytes_ = b"".join(v.to_bytes(4, "little") for v in [0, 1, 3])
        self.assertEqual(segment_map.decode_coco_rle_counts(bytes_), [0, 1, 3])

    def test_decode_coco_rle_odd_length_returns_empty(self):
        # Wire format is u32-aligned; anything else is malformed.
        self.assertEqual(segment_map.decode_coco_rle_counts(b"\x00\x00"), [])

    def test_image_id_from_coco_stem(self):
        # COCO val2017 filenames are zero-padded numeric strings.
        self.assertEqual(segment_map._image_id_from_stem("000000000139"), 139)
        self.assertEqual(segment_map._image_id_from_stem("42"), 42)
        # Pure zeros → 0 (COCO reserves 0 as "no annotation").
        self.assertEqual(segment_map._image_id_from_stem("000000"), 0)


# ── depth_rmse ────────────────────────────────────────────────

class TestDepthRmse(unittest.TestCase):
    def test_decode_prediction_valid(self):
        # A 2x2 depth of [0.1, 0.2, 0.3, 0.4] normalized.
        values = [0.1, 0.2, 0.3, 0.4]
        raw = b"".join(struct.pack("<f", v) for v in values)
        pj = {
            "depth": {
                "width": 2,
                "height": 2,
                "scale": "normalized",
                "data_base64": base64.b64encode(raw).decode(),
            }
        }
        result = depth_rmse.decode_prediction(pj)
        self.assertIsNotNone(result)
        w, h, scale, values_out = result
        self.assertEqual(w, 2)
        self.assertEqual(h, 2)
        self.assertEqual(scale, "normalized")
        for got, want in zip(values_out, values):
            self.assertAlmostEqual(got, want, places=6)

    def test_decode_prediction_wrong_size_returns_none(self):
        # 2×2 declared but only 3 f32 payload → mismatch → None.
        raw = b"".join(struct.pack("<f", v) for v in [0.1, 0.2, 0.3])
        pj = {
            "depth": {
                "width": 2,
                "height": 2,
                "scale": "raw",
                "data_base64": base64.b64encode(raw).decode(),
            }
        }
        self.assertIsNone(depth_rmse.decode_prediction(pj))


# ── flow_epe ──────────────────────────────────────────────────

class TestFlowEpe(unittest.TestCase):
    def test_decode_prediction_valid(self):
        # 2x2 flow with dx = 1.0, dy = -2.0 uniform.
        values: list = []
        for _ in range(4):
            values.append(1.0)
            values.append(-2.0)
        raw = b"".join(struct.pack("<f", v) for v in values)
        pj = {
            "flow": {
                "width": 2,
                "height": 2,
                "data_base64": base64.b64encode(raw).decode(),
            }
        }
        result = flow_epe.decode_prediction(pj)
        self.assertIsNotNone(result)
        w, h, dx, dy = result
        self.assertEqual(w, 2)
        self.assertEqual(h, 2)
        # dx and dy are 2x2 numpy arrays.
        self.assertEqual(dx.shape, (2, 2))
        self.assertEqual(dy.shape, (2, 2))
        for row in dx:
            for v in row:
                self.assertAlmostEqual(v, 1.0)
        for row in dy:
            for v in row:
                self.assertAlmostEqual(v, -2.0)

    def test_decode_prediction_wrong_size_returns_none(self):
        # 2x2 needs w*h*8 = 32 bytes; supply 30.
        raw = b"\x00" * 30
        pj = {
            "flow": {
                "width": 2,
                "height": 2,
                "data_base64": base64.b64encode(raw).decode(),
            }
        }
        self.assertIsNone(flow_epe.decode_prediction(pj))


if __name__ == "__main__":
    # Gate on numpy for flow_epe.decode_prediction; skip that
    # class when numpy isn't installed.  depth_rmse.decode_prediction
    # is pure-stdlib.
    try:
        import numpy as _  # noqa: F401
    except ImportError:
        print("skipping flow_epe tests: numpy not installed")
        # Remove the flow test class.
        del TestFlowEpe
    unittest.main(verbosity=2)
