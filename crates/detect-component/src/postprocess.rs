//! Postprocessing for the YOLOv8n `[1, 84, 8400]` tensor output.
//!
//! Stages 7–12 of the M10 pipeline decomposition
//! (docs/milestone-10-plan.md §3):
//!
//!   split → filter (confidence) → nms (per-class greedy) →
//!   coord_transform (undo letterbox) → cap_max
//!
//! The 84 rows of the raw output are `[cx, cy, w, h, cls0..cls79]`
//! where cx/cy/w/h are already in the letterboxed 640-px pixel space
//! and cls scores are pre-sigmoided during the graph (YOLOv8 has a
//! `Sigmoid` op just before the head). The 8400 columns are anchor
//! positions.
//!
//! Split into a set of small pure functions so each has its own golden
//! test; the wiring in `crate::detect` composes them.
//!
//! Reference: matches the ONNX-inference recipe published in the
//! Ultralytics repo (`examples/YOLOv8-ONNXRuntime/`) and is exercised
//! against Python's ORT output in `tests/e2e.rs`.

use crate::preprocess::LetterboxInfo;

/// One raw candidate straight out of the raw-tensor split. Coordinates
/// are cx/cy/w/h in the letterboxed pixel space (0..target_size).
#[derive(Debug, Clone, PartialEq)]
pub struct RawDetection {
    pub cx: f32,
    pub cy: f32,
    pub w: f32,
    pub h: f32,
    pub class_id: u32,
    pub score: f32,
}

/// A finished detection ready to hand back through the WIT boundary.
#[derive(Debug, Clone, PartialEq)]
pub struct FinalDetection {
    /// COCO-class string label ("person", "bus", ...).
    pub label: String,
    /// Model score in [0.0, 1.0].
    pub confidence: f32,
    /// Normalised top-left xywh, all four in [0.0, 1.0] relative to the
    /// caller's original image.
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Split the YOLOv8n `[1, 84, 8400]` raw output into per-column candidates
/// and drop everything whose max-class score is below `confidence`.
///
/// The raw tensor is stored row-major in the returned `Vec<f32>` (ORT's
/// convention), so a given column `c` is `data[row * 8400 + c]`. The
/// function walks all 8400 columns once, computing per-column argmax
/// over the 80 class rows and filtering as it goes.
///
/// Cost: 8400 * (4 + 80) = ~700k f32 reads. Native <1 ms; wasm 3–4x.
pub fn split_and_filter(
    raw: &[f32],
    rows: usize,   // 84 for YOLOv8n
    cols: usize,   // 8400 for YOLOv8n
    confidence: f32,
) -> Result<Vec<RawDetection>, String> {
    if rows < 5 {
        return Err(format!(
            "split_and_filter: expected >=5 rows (4 coord + >=1 class); got {rows}"
        ));
    }
    let expected = rows * cols;
    if raw.len() != expected {
        return Err(format!(
            "split_and_filter: expected {rows} x {cols} = {expected} f32s; got {}",
            raw.len()
        ));
    }
    let num_classes = rows - 4;
    let mut out: Vec<RawDetection> = Vec::new();
    for c in 0..cols {
        // Argmax over the 80 class rows for this column.
        let mut best_id = 0u32;
        let mut best_score = raw[4 * cols + c];
        for k in 1..num_classes {
            let s = raw[(4 + k) * cols + c];
            if s > best_score {
                best_score = s;
                best_id = k as u32;
            }
        }
        if best_score < confidence {
            continue;
        }
        out.push(RawDetection {
            cx: raw[c],
            cy: raw[cols + c],
            w: raw[2 * cols + c],
            h: raw[3 * cols + c],
            class_id: best_id,
            score: best_score,
        });
    }
    Ok(out)
}

/// Compute Intersection-over-Union between two xyxy boxes.
///
/// Public because the coord transform helpers below and the tests both
/// want it. Guards against empty union (returns 0.0) — happens when
/// either box has zero area.
pub fn iou_xyxy(a: [f32; 4], b: [f32; 4]) -> f32 {
    let ix1 = a[0].max(b[0]);
    let iy1 = a[1].max(b[1]);
    let ix2 = a[2].min(b[2]);
    let iy2 = a[3].min(b[3]);
    let iw = (ix2 - ix1).max(0.0);
    let ih = (iy2 - iy1).max(0.0);
    let inter = iw * ih;
    let area_a = (a[2] - a[0]).max(0.0) * (a[3] - a[1]).max(0.0);
    let area_b = (b[2] - b[0]).max(0.0) * (b[3] - b[1]).max(0.0);
    let union = area_a + area_b - inter;
    if union <= 0.0 {
        0.0
    } else {
        inter / union
    }
}

/// Per-class greedy Non-Maximum Suppression. Sorts within each class by
/// score descending, keeps the highest, drops every remaining box whose
/// IoU against the kept one exceeds `iou`, repeats.
///
/// The mutation shape (sort + retain) is deliberate — it's the fastest
/// pattern that stays in safe Rust for the sizes involved. Post-filter
/// candidate counts are typically <50 for detect workloads; even a
/// pathological 1000 lands in single-digit milliseconds.
pub fn non_max_suppression(
    mut candidates: Vec<RawDetection>,
    iou: f32,
) -> Vec<RawDetection> {
    if candidates.is_empty() {
        return candidates;
    }
    // Sort globally by (class_id, -score) so per-class blocks are
    // score-sorted descending.
    candidates.sort_by(|a, b| {
        a.class_id
            .cmp(&b.class_id)
            .then_with(|| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal))
    });

    // Convert cxcywh → xyxy once, reuse across the loop.
    let xyxy: Vec<[f32; 4]> = candidates
        .iter()
        .map(|d| [
            d.cx - d.w * 0.5,
            d.cy - d.h * 0.5,
            d.cx + d.w * 0.5,
            d.cy + d.h * 0.5,
        ])
        .collect();

    let mut keep_mask = vec![true; candidates.len()];

    // Walk one class at a time so we compare only same-class boxes.
    let mut start = 0;
    while start < candidates.len() {
        let cls = candidates[start].class_id;
        let mut end = start + 1;
        while end < candidates.len() && candidates[end].class_id == cls {
            end += 1;
        }
        for i in start..end {
            if !keep_mask[i] {
                continue;
            }
            for j in (i + 1)..end {
                if !keep_mask[j] {
                    continue;
                }
                if iou_xyxy(xyxy[i], xyxy[j]) > iou {
                    keep_mask[j] = false;
                }
            }
        }
        start = end;
    }

    candidates
        .into_iter()
        .zip(keep_mask.into_iter())
        .filter_map(|(d, keep)| if keep { Some(d) } else { None })
        .collect()
}

/// Undo the letterbox transform on one raw detection and re-express its
/// box as normalised top-left xywh in the original image's pixel space.
///
/// Steps: cxcywh → xyxy (still letterboxed pixels) → subtract pad_x/pad_y
/// → divide by scale → clamp to source dims → normalise by source dims →
/// wrap in FinalDetection with the label. Matches
/// `scratchpad/compute_reference.py`'s inverse-letterbox block.
pub fn coord_transform(
    d: &RawDetection,
    info: &LetterboxInfo,
    labels: &[String],
) -> Result<FinalDetection, String> {
    let sw = info.source_width as f32;
    let sh = info.source_height as f32;
    if sw <= 0.0 || sh <= 0.0 {
        return Err(format!(
            "coord_transform: source dims must be positive; got {}x{}",
            info.source_width, info.source_height
        ));
    }

    let x1 = d.cx - d.w * 0.5;
    let y1 = d.cy - d.h * 0.5;
    let x2 = d.cx + d.w * 0.5;
    let y2 = d.cy + d.h * 0.5;

    let x1 = ((x1 - info.pad_x as f32) / info.scale).clamp(0.0, sw);
    let y1 = ((y1 - info.pad_y as f32) / info.scale).clamp(0.0, sh);
    let x2 = ((x2 - info.pad_x as f32) / info.scale).clamp(0.0, sw);
    let y2 = ((y2 - info.pad_y as f32) / info.scale).clamp(0.0, sh);

    let idx = d.class_id as usize;
    let label = labels
        .get(idx)
        .ok_or_else(|| format!(
            "coord_transform: class-id {idx} out of range (labels has {})",
            labels.len()
        ))?
        .clone();

    Ok(FinalDetection {
        label,
        confidence: d.score,
        x: x1 / sw,
        y: y1 / sh,
        width: (x2 - x1) / sw,
        height: (y2 - y1) / sh,
    })
}

/// Decode an RT-DETR `(logits, pred_boxes)` output pair into
/// `FinalDetection`s in the caller's original image space.
///
/// RT-DETR post-processing per `RTDetrImageProcessor.post_process_object_detection`:
///   1. `prob = sigmoid(logits)` (focal-loss head, not softmax)
///   2. `topk(prob.view(-1), num_queries)` → pick the top
///      `num_queries` scores across the full `(query, class)` space.
///   3. `box_idx = topk_idx // num_classes`, `class_idx = topk_idx % num_classes`.
///   4. `pred_boxes[box_idx]` is normalized `cxcywh` in `[0, 1]`;
///      convert to `xyxy` and rescale by the original image dimensions.
///   5. Filter by `confidence`.
///
/// No NMS.  DETR-family models are set-based: the 300-query encoder
/// learns to deduplicate at training time, so top-K already produces
/// the final set.
///
/// Returns detections in `FinalDetection` shape (normalized `xywh`
/// relative to the source image + label lookup), same as the YOLO
/// pathway's output.
pub fn rtdetr_decode(
    logits: &[f32],
    pred_boxes: &[f32],
    num_queries: usize,
    num_classes: usize,
    source_width: u32,
    source_height: u32,
    labels: &[String],
    confidence: f32,
) -> Result<Vec<FinalDetection>, String> {
    let expected_logits = num_queries * num_classes;
    if logits.len() != expected_logits {
        return Err(format!(
            "rtdetr_decode: expected {num_queries} x {num_classes} = {expected_logits} logits; got {}",
            logits.len(),
        ));
    }
    let expected_boxes = num_queries * 4;
    if pred_boxes.len() != expected_boxes {
        return Err(format!(
            "rtdetr_decode: expected {num_queries} x 4 = {expected_boxes} box coords; got {}",
            pred_boxes.len(),
        ));
    }
    if source_width == 0 || source_height == 0 {
        return Err(format!(
            "rtdetr_decode: source dims must be positive; got {source_width}x{source_height}"
        ));
    }
    if labels.len() != num_classes {
        return Err(format!(
            "rtdetr_decode: labels/classes mismatch: {} vs {num_classes}",
            labels.len(),
        ));
    }

    // Score matrix in query-major order: prob[q * num_classes + c].
    // Compute sigmoid + track the top `num_queries` scored (q, c)
    // pairs by score.  For 300 queries × 80 classes = 24000 pairs
    // this is cheap enough to just sort — one full sort at ~24k
    // entries dominates the top-K by a hair but has no state.
    let mut scored: Vec<(f32, usize, usize)> = Vec::with_capacity(expected_logits);
    for q in 0..num_queries {
        for c in 0..num_classes {
            let logit = logits[q * num_classes + c];
            let prob = 1.0 / (1.0 + (-logit).exp());
            scored.push((prob, q, c));
        }
    }
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    // Take the top `num_queries` (canonical RT-DETR num_top_queries)
    // then confidence-filter.  This matches HF's default
    // `num_top_queries=num_queries=300`.
    //
    // Note: source_width / source_height are unused here.  RT-DETR
    // preprocessing is direct-resize (no letterbox), so the model's
    // normalized `[0, 1]` outputs already correspond one-to-one with
    // the original image's normalized coordinates.  The parameters
    // stay in the signature for symmetry with `coord_transform` and
    // to sanity-check zero-dim inputs above.

    let mut out: Vec<FinalDetection> = Vec::new();
    for &(prob, q, c) in scored.iter().take(num_queries) {
        if prob < confidence {
            break;
        }
        // pred_boxes[q, 0..4] = [cx, cy, w, h] normalized in [0, 1].
        let base = q * 4;
        let cx = pred_boxes[base];
        let cy = pred_boxes[base + 1];
        let w = pred_boxes[base + 2];
        let h = pred_boxes[base + 3];
        let mut x1 = cx - 0.5 * w;
        let mut y1 = cy - 0.5 * h;
        let mut x2 = cx + 0.5 * w;
        let mut y2 = cy + 0.5 * h;
        x1 = x1.clamp(0.0, 1.0);
        y1 = y1.clamp(0.0, 1.0);
        x2 = x2.clamp(0.0, 1.0);
        y2 = y2.clamp(0.0, 1.0);
        if x2 <= x1 || y2 <= y1 {
            continue;
        }

        let label = labels
            .get(c)
            .ok_or_else(|| format!(
                "rtdetr_decode: class-id {c} out of range (labels has {})",
                labels.len(),
            ))?
            .clone();

        out.push(FinalDetection {
            label,
            confidence: prob,
            x: x1,
            y: y1,
            width: x2 - x1,
            height: y2 - y1,
        });
    }
    Ok(out)
}

/// Sort by confidence descending and truncate at `max_detections`. If
/// `max_detections == 0` returns everything (defensive — a zero cap is
/// almost certainly a bug in the caller's code, but truncating to zero
/// silently is worse than returning the full list and letting them
/// discover it).
pub fn cap_max(mut dets: Vec<FinalDetection>, max_detections: u32) -> Vec<FinalDetection> {
    dets.sort_by(|a, b| {
        b.confidence
            .partial_cmp(&a.confidence)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if max_detections > 0 && dets.len() > max_detections as usize {
        dets.truncate(max_detections as usize);
    }
    dets
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels_dummy() -> Vec<String> {
        (0..80)
            .map(|i| format!("class-{i}"))
            .collect()
    }

    #[test]
    fn iou_xyxy_zero_when_disjoint() {
        assert_eq!(iou_xyxy([0.0, 0.0, 10.0, 10.0], [20.0, 20.0, 30.0, 30.0]), 0.0);
    }

    #[test]
    fn iou_xyxy_one_when_identical() {
        let iou = iou_xyxy([0.0, 0.0, 10.0, 10.0], [0.0, 0.0, 10.0, 10.0]);
        assert!((iou - 1.0).abs() < 1e-6, "got {iou}");
    }

    #[test]
    fn iou_xyxy_hand_verified_overlap() {
        // A = [0,0,10,10] area 100. B = [5,5,15,15] area 100.
        // Intersection = [5,5,10,10] area 25. Union = 100+100-25 = 175.
        // IoU = 25/175 = 0.14285714...
        let iou = iou_xyxy([0.0, 0.0, 10.0, 10.0], [5.0, 5.0, 15.0, 15.0]);
        assert!((iou - 25.0 / 175.0).abs() < 1e-6, "got {iou}");
    }

    #[test]
    fn iou_xyxy_handles_zero_area() {
        assert_eq!(iou_xyxy([0.0, 0.0, 0.0, 10.0], [5.0, 5.0, 15.0, 15.0]), 0.0);
    }

    #[test]
    fn nms_drops_two_overlapping_same_class_boxes_keeps_higher() {
        let candidates = vec![
            RawDetection { cx: 5.0, cy: 5.0, w: 10.0, h: 10.0, class_id: 0, score: 0.9 },
            RawDetection { cx: 6.0, cy: 6.0, w: 10.0, h: 10.0, class_id: 0, score: 0.8 },
        ];
        // IoU between [0,0,10,10] and [1,1,11,11] = 81 / (100+100-81) = 81/119 ≈ 0.68
        let kept = non_max_suppression(candidates, 0.5);
        assert_eq!(kept.len(), 1);
        assert!((kept[0].score - 0.9).abs() < 1e-6);
    }

    #[test]
    fn nms_keeps_overlapping_boxes_of_different_classes() {
        let candidates = vec![
            RawDetection { cx: 5.0, cy: 5.0, w: 10.0, h: 10.0, class_id: 0, score: 0.9 },
            RawDetection { cx: 5.0, cy: 5.0, w: 10.0, h: 10.0, class_id: 1, score: 0.8 },
        ];
        let kept = non_max_suppression(candidates, 0.5);
        assert_eq!(kept.len(), 2);
    }

    #[test]
    fn nms_keeps_lightly_overlapping_boxes() {
        // Two boxes IoU ≈ 0.14 (from `iou_xyxy_hand_verified_overlap`),
        // both class 0. IoU threshold 0.5 keeps both; threshold 0.1
        // drops the lower-scoring.
        let candidates = vec![
            RawDetection { cx: 5.0, cy: 5.0, w: 10.0, h: 10.0, class_id: 0, score: 0.9 },
            RawDetection { cx: 10.0, cy: 10.0, w: 10.0, h: 10.0, class_id: 0, score: 0.8 },
        ];
        let kept = non_max_suppression(candidates.clone(), 0.5);
        assert_eq!(kept.len(), 2);
        let kept_strict = non_max_suppression(candidates, 0.1);
        assert_eq!(kept_strict.len(), 1);
    }

    #[test]
    fn nms_empty_in_empty_out() {
        assert!(non_max_suppression(Vec::new(), 0.5).is_empty());
    }

    #[test]
    fn nms_five_hand_picked_boxes_iou_0_5() {
        // The plan §7.1 fixture: 5 overlapping boxes with hand-computed
        // keep/drop at IoU 0.5. Layout (single class, single score
        // level so ordering is stable):
        //   #0 (5,5,15,15)  score 0.9  KEEP
        //   #1 (6,6,16,16)  score 0.85 iou vs #0 = 81/119 ≈ 0.681 DROP
        //   #2 (30,30,40,40) score 0.8  iou vs #0 = 0     KEEP
        //   #3 (31,31,41,41) score 0.75 iou vs #2 = 0.681 DROP
        //   #4 (100,100,110,110) score 0.7 KEEP
        let candidates = vec![
            RawDetection { cx: 10.0, cy: 10.0, w: 10.0, h: 10.0, class_id: 0, score: 0.9 },
            RawDetection { cx: 11.0, cy: 11.0, w: 10.0, h: 10.0, class_id: 0, score: 0.85 },
            RawDetection { cx: 35.0, cy: 35.0, w: 10.0, h: 10.0, class_id: 0, score: 0.8 },
            RawDetection { cx: 36.0, cy: 36.0, w: 10.0, h: 10.0, class_id: 0, score: 0.75 },
            RawDetection { cx: 105.0, cy: 105.0, w: 10.0, h: 10.0, class_id: 0, score: 0.7 },
        ];
        let kept = non_max_suppression(candidates, 0.5);
        assert_eq!(kept.len(), 3);
        // Sorted by score desc within a class.
        assert!((kept[0].score - 0.9).abs() < 1e-6);
        assert!((kept[1].score - 0.8).abs() < 1e-6);
        assert!((kept[2].score - 0.7).abs() < 1e-6);
    }

    #[test]
    fn nms_at_high_iou_threshold_keeps_everyone() {
        // Same fixture but IoU 0.7 doesn't threshold the 0.68 pair.
        let candidates = vec![
            RawDetection { cx: 10.0, cy: 10.0, w: 10.0, h: 10.0, class_id: 0, score: 0.9 },
            RawDetection { cx: 11.0, cy: 11.0, w: 10.0, h: 10.0, class_id: 0, score: 0.85 },
        ];
        let kept = non_max_suppression(candidates, 0.7);
        assert_eq!(kept.len(), 2);
    }

    #[test]
    fn coord_transform_undoes_letterbox_and_labels() {
        // Letterbox: 800x600 → 640x640, scale 0.8, pad_y 80.
        // A detection at cx=320,cy=320,w=64,h=64 in the 640-space is:
        //   xyxy = [288, 288, 352, 352]
        //   subtract pad: [288, 208, 352, 272]
        //   / 0.8 = [360, 260, 440, 340]
        //   normalised: [360/800, 260/600, 80/800, 80/600]
        //             = [0.45, 0.4333, 0.10, 0.1333]
        let info = LetterboxInfo {
            source_width: 800,
            source_height: 600,
            target_size: 640,
            scale: 0.8,
            pad_x: 0,
            pad_y: 80,
        };
        let raw = RawDetection {
            cx: 320.0,
            cy: 320.0,
            w: 64.0,
            h: 64.0,
            class_id: 5,
            score: 0.7,
        };
        let d = coord_transform(&raw, &info, &labels_dummy()).unwrap();
        assert_eq!(d.label, "class-5");
        assert!((d.x - 0.45).abs() < 1e-4, "x {}", d.x);
        assert!((d.y - 260.0 / 600.0).abs() < 1e-4, "y {}", d.y);
        assert!((d.width - 0.10).abs() < 1e-4, "w {}", d.width);
        assert!((d.height - 80.0 / 600.0).abs() < 1e-4, "h {}", d.height);
    }

    #[test]
    fn coord_transform_clamps_boxes_that_stray_off_source() {
        let info = LetterboxInfo {
            source_width: 100,
            source_height: 100,
            target_size: 640,
            scale: 6.4,
            pad_x: 0,
            pad_y: 0,
        };
        // Detection extending past the right/bottom edge in scaled
        // pixel space. Expect clamp to [0,1].
        let raw = RawDetection {
            cx: 640.0,
            cy: 640.0,
            w: 200.0,
            h: 200.0,
            class_id: 0,
            score: 0.5,
        };
        let d = coord_transform(&raw, &info, &labels_dummy()).unwrap();
        assert!(d.x + d.width <= 1.0 + 1e-6);
        assert!(d.y + d.height <= 1.0 + 1e-6);
    }

    #[test]
    fn coord_transform_rejects_out_of_range_class_id() {
        let info = LetterboxInfo {
            source_width: 100,
            source_height: 100,
            target_size: 640,
            scale: 6.4,
            pad_x: 0,
            pad_y: 0,
        };
        let raw = RawDetection {
            cx: 50.0,
            cy: 50.0,
            w: 20.0,
            h: 20.0,
            class_id: 999,
            score: 0.5,
        };
        assert!(coord_transform(&raw, &info, &labels_dummy()).is_err());
    }

    #[test]
    fn cap_max_sorts_and_truncates() {
        let ds = vec![
            FinalDetection { label: "a".into(), confidence: 0.5, x: 0.0, y: 0.0, width: 0.1, height: 0.1 },
            FinalDetection { label: "b".into(), confidence: 0.9, x: 0.0, y: 0.0, width: 0.1, height: 0.1 },
            FinalDetection { label: "c".into(), confidence: 0.7, x: 0.0, y: 0.0, width: 0.1, height: 0.1 },
        ];
        let capped = cap_max(ds, 2);
        assert_eq!(capped.len(), 2);
        assert_eq!(capped[0].label, "b");
        assert_eq!(capped[1].label, "c");
    }

    #[test]
    fn cap_max_zero_returns_full_sorted_list() {
        let ds = vec![
            FinalDetection { label: "a".into(), confidence: 0.5, x: 0.0, y: 0.0, width: 0.1, height: 0.1 },
            FinalDetection { label: "b".into(), confidence: 0.9, x: 0.0, y: 0.0, width: 0.1, height: 0.1 },
        ];
        let capped = cap_max(ds, 0);
        assert_eq!(capped.len(), 2);
        assert_eq!(capped[0].label, "b");
    }

    #[test]
    fn split_and_filter_returns_only_above_threshold() {
        // Build a tiny 5x3 tensor: 4 coord rows + 1 class row, 3 cols.
        // Row-major storage. Cols and scores:
        //   col 0: cx=10 cy=20 w=30 h=40 score=0.9
        //   col 1: cx=11 cy=21 w=31 h=41 score=0.4
        //   col 2: cx=12 cy=22 w=32 h=42 score=0.7
        let raw = vec![
            10.0, 11.0, 12.0,  // row 0: cx
            20.0, 21.0, 22.0,  // row 1: cy
            30.0, 31.0, 32.0,  // row 2: w
            40.0, 41.0, 42.0,  // row 3: h
            0.9, 0.4, 0.7,     // row 4: class 0 score
        ];
        let out = split_and_filter(&raw, 5, 3, 0.5).unwrap();
        assert_eq!(out.len(), 2);
        // Order is column-scan so col 0 then col 2.
        assert!((out[0].score - 0.9).abs() < 1e-6);
        assert!((out[0].cx - 10.0).abs() < 1e-6);
        assert!((out[1].score - 0.7).abs() < 1e-6);
        assert!((out[1].cx - 12.0).abs() < 1e-6);
    }

    #[test]
    fn split_and_filter_argmax_picks_highest_class() {
        // 6x1 tensor: 4 coord rows + 2 class rows, 1 col.
        // Class 0 score 0.3, class 1 score 0.8 → argmax = 1.
        let raw = vec![10.0, 20.0, 30.0, 40.0, 0.3, 0.8];
        let out = split_and_filter(&raw, 6, 1, 0.5).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].class_id, 1);
        assert!((out[0].score - 0.8).abs() < 1e-6);
    }

    #[test]
    fn split_and_filter_rejects_wrong_size() {
        assert!(split_and_filter(&[0.0f32; 12], 5, 3, 0.5).is_err());
        assert!(split_and_filter(&[0.0f32; 15], 4, 3, 0.5).is_err()); // rows<5
    }
}
