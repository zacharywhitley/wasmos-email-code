//! Non-max suppression.  Mirrors the
//! `tegmentum:cognition-vision@1.0.0/nms` WIT interface.

use cognition_vision::{BoundingBox, Detection, DetectionList};

/// Greedy IoU-based non-max suppression.  Sorts detections
/// descending by score, then iteratively takes the highest-
/// score remaining detection and drops any others that
/// overlap it above `iou_threshold`.
///
/// `iou_threshold` is clamped to `[0.0, 1.0]`.  A value at 1.0
/// (or above) suppresses nothing; 0.0 suppresses every
/// non-primary overlap.
///
/// The returned list is score-ordered descending — the caller
/// truncates to a max-count if needed.
pub fn run(input: DetectionList, iou_threshold: f32) -> DetectionList {
    let threshold = iou_threshold.clamp(0.0, 1.0);

    // Sort descending by score (NaN scores sink to the end).
    let mut candidates = input.detections;
    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut kept: Vec<Detection> = Vec::with_capacity(candidates.len());
    for candidate in candidates.into_iter() {
        let suppress = kept
            .iter()
            .any(|k| iou(&k.bbox, &candidate.bbox) > threshold);
        if !suppress {
            kept.push(candidate);
        }
    }

    DetectionList { detections: kept }
}

/// Intersection-over-union between two axis-aligned boxes.
/// Returns `0.0` when either box has non-positive area.
pub fn iou(a: &BoundingBox, b: &BoundingBox) -> f32 {
    if a.width <= 0.0 || a.height <= 0.0 || b.width <= 0.0 || b.height <= 0.0 {
        return 0.0;
    }
    let ax0 = a.x;
    let ay0 = a.y;
    let ax1 = a.x + a.width;
    let ay1 = a.y + a.height;
    let bx0 = b.x;
    let by0 = b.y;
    let bx1 = b.x + b.width;
    let by1 = b.y + b.height;

    let ix0 = ax0.max(bx0);
    let iy0 = ay0.max(by0);
    let ix1 = ax1.min(bx1);
    let iy1 = ay1.min(by1);
    let iw = (ix1 - ix0).max(0.0);
    let ih = (iy1 - iy0).max(0.0);
    let inter = iw * ih;
    if inter <= 0.0 {
        return 0.0;
    }
    let a_area = a.width * a.height;
    let b_area = b.width * b.height;
    let union = a_area + b_area - inter;
    if union <= 0.0 {
        0.0
    } else {
        inter / union
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_at(x: f32, y: f32, w: f32, h: f32, score: f32) -> Detection {
        Detection {
            bbox: BoundingBox {
                x,
                y,
                width: w,
                height: h,
                confidence: score,
            },
            class_id: 0,
            label: String::new(),
            score,
        }
    }

    #[test]
    fn empty_input_returns_empty_output() {
        let out = run(DetectionList { detections: vec![] }, 0.5);
        assert!(out.detections.is_empty());
    }

    #[test]
    fn single_detection_passes_through() {
        let input = DetectionList {
            detections: vec![box_at(0.0, 0.0, 10.0, 10.0, 0.9)],
        };
        let out = run(input, 0.5);
        assert_eq!(out.detections.len(), 1);
    }

    #[test]
    fn overlapping_boxes_suppress_to_the_highest_score() {
        // Three boxes at essentially the same location with
        // different scores → NMS keeps only the top-score box.
        let input = DetectionList {
            detections: vec![
                box_at(0.0, 0.0, 10.0, 10.0, 0.5),
                box_at(1.0, 1.0, 10.0, 10.0, 0.9),
                box_at(0.5, 0.5, 10.0, 10.0, 0.7),
            ],
        };
        let out = run(input, 0.5);
        assert_eq!(out.detections.len(), 1);
        assert!((out.detections[0].score - 0.9).abs() < 1e-6);
    }

    #[test]
    fn non_overlapping_boxes_all_survive() {
        let input = DetectionList {
            detections: vec![
                box_at(0.0, 0.0, 5.0, 5.0, 0.9),
                box_at(20.0, 20.0, 5.0, 5.0, 0.8),
                box_at(50.0, 50.0, 5.0, 5.0, 0.7),
            ],
        };
        let out = run(input, 0.5);
        assert_eq!(out.detections.len(), 3);
        // Ordering: score descending.
        assert!(out.detections[0].score >= out.detections[1].score);
        assert!(out.detections[1].score >= out.detections[2].score);
    }

    #[test]
    fn iou_identical_boxes_is_one() {
        let b = BoundingBox {
            x: 0.0,
            y: 0.0,
            width: 4.0,
            height: 4.0,
            confidence: 1.0,
        };
        assert!((iou(&b, &b) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn iou_disjoint_boxes_is_zero() {
        let a = BoundingBox {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            confidence: 1.0,
        };
        let b = BoundingBox {
            x: 10.0,
            y: 10.0,
            width: 1.0,
            height: 1.0,
            confidence: 1.0,
        };
        assert_eq!(iou(&a, &b), 0.0);
    }

    #[test]
    fn iou_half_overlap_is_one_third() {
        // Two unit boxes overlapping by 0.5 in x — intersection
        // area 0.5, union area 1.5 → IoU = 1/3.
        let a = BoundingBox {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            confidence: 1.0,
        };
        let b = BoundingBox {
            x: 0.5,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            confidence: 1.0,
        };
        let got = iou(&a, &b);
        assert!((got - (1.0 / 3.0)).abs() < 1e-6, "got {got}");
    }

    #[test]
    fn threshold_at_one_keeps_all_overlaps() {
        // High threshold → nothing gets suppressed.
        let input = DetectionList {
            detections: vec![
                box_at(0.0, 0.0, 10.0, 10.0, 0.9),
                box_at(0.5, 0.5, 10.0, 10.0, 0.7),
            ],
        };
        let out = run(input, 1.0);
        assert_eq!(out.detections.len(), 2);
    }
}
