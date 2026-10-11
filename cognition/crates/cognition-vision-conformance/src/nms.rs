//! Conformance suite for `cognition:vision/nms`.
//!
//! Non-max-suppression is deterministic given
//! (input detection list, IoU threshold): the highest-scoring
//! detection wins, then every remaining detection whose IoU
//! with any already-kept detection exceeds `iou_threshold` is
//! dropped.  Every implementation MUST produce identical
//! output up to the [`DetectionListOracle`]'s
//! IoU-based-matching tolerance.

use cognition_pipeline_conformance::{ConformanceCase, Suite};
use cognition_vision::{BoundingBox, Detection, DetectionList};

/// NMS input carrier — a detection list + IoU threshold.
#[derive(Debug, Clone, PartialEq)]
pub struct NmsInput {
    /// Detections to suppress.
    pub detections: DetectionList,
    /// Minimum IoU that triggers suppression.  Detections with
    /// IoU >= threshold against an already-kept detection get
    /// dropped.
    pub iou_threshold: f32,
}

impl NmsInput {
    /// Convenience constructor.
    pub fn new(detections: Vec<Detection>, iou_threshold: f32) -> Self {
        Self {
            detections: DetectionList { detections },
            iou_threshold,
        }
    }
}

fn det(cls: u32, x: f32, y: f32, w: f32, h: f32, score: f32) -> Detection {
    Detection {
        bbox: BoundingBox {
            x, y, width: w, height: h, confidence: score,
        },
        class_id: cls,
        label: String::new(),
        score,
    }
}

/// Build the standard NMS conformance suite.
///
/// Cases:
///
/// 1. **empty-in-empty-out** — Empty input → empty output.
/// 2. **single-detection-passthrough** — One detection →
///    one-detection output (no self-suppression).
/// 3. **complete-overlap-drops-lower-score** — Two
///    identical-bbox detections with different scores → keep
///    the higher-scored one.
/// 4. **disjoint-boxes-both-kept** — Two disjoint bboxes →
///    both survive regardless of threshold.
/// 5. **partial-overlap-above-threshold** — Two detections
///    with IoU 0.5, threshold 0.4 → lower-score dropped.
/// 6. **partial-overlap-below-threshold** — Same two, threshold
///    0.6 → both kept.
/// 7. **different-classes-no-suppression** — Same bbox,
///    different class_id → both kept (NMS is per-class).
pub fn nms_suite() -> Suite<NmsInput, DetectionList> {
    Suite::new("cognition:vision/nms", "1.0.0")
        .with_case(ConformanceCase::new(
            "empty-in-empty-out",
            NmsInput::new(Vec::new(), 0.5),
            DetectionList { detections: Vec::new() },
        ))
        .with_case(ConformanceCase::new(
            "single-detection-passthrough",
            NmsInput::new(vec![det(0, 0.0, 0.0, 10.0, 10.0, 0.9)], 0.5),
            DetectionList {
                detections: vec![det(0, 0.0, 0.0, 10.0, 10.0, 0.9)],
            },
        ))
        .with_case(ConformanceCase::new(
            "complete-overlap-drops-lower-score",
            NmsInput::new(
                vec![
                    det(0, 0.0, 0.0, 10.0, 10.0, 0.9),
                    det(0, 0.0, 0.0, 10.0, 10.0, 0.5),
                ],
                0.5,
            ),
            DetectionList {
                detections: vec![det(0, 0.0, 0.0, 10.0, 10.0, 0.9)],
            },
        ))
        .with_case(ConformanceCase::new(
            "disjoint-boxes-both-kept",
            NmsInput::new(
                vec![
                    det(0, 0.0, 0.0, 10.0, 10.0, 0.9),
                    det(0, 100.0, 100.0, 10.0, 10.0, 0.8),
                ],
                0.1,
            ),
            DetectionList {
                detections: vec![
                    det(0, 0.0, 0.0, 10.0, 10.0, 0.9),
                    det(0, 100.0, 100.0, 10.0, 10.0, 0.8),
                ],
            },
        ))
        .with_case(ConformanceCase::new(
            "partial-overlap-above-threshold",
            NmsInput::new(
                vec![
                    det(0, 0.0, 0.0, 10.0, 10.0, 0.9),
                    det(0, 5.0, 0.0, 10.0, 10.0, 0.7),
                ],
                0.3,
            ),
            DetectionList {
                detections: vec![det(0, 0.0, 0.0, 10.0, 10.0, 0.9)],
            },
        ))
        .with_case(ConformanceCase::new(
            "partial-overlap-below-threshold",
            NmsInput::new(
                vec![
                    det(0, 0.0, 0.0, 10.0, 10.0, 0.9),
                    det(0, 5.0, 0.0, 10.0, 10.0, 0.7),
                ],
                0.5,
            ),
            DetectionList {
                detections: vec![
                    det(0, 0.0, 0.0, 10.0, 10.0, 0.9),
                    det(0, 5.0, 0.0, 10.0, 10.0, 0.7),
                ],
            },
        ))
        .with_case(ConformanceCase::new(
            "different-classes-no-suppression",
            NmsInput::new(
                vec![
                    det(0, 0.0, 0.0, 10.0, 10.0, 0.9),
                    det(1, 0.0, 0.0, 10.0, 10.0, 0.9),
                ],
                0.1,
            ),
            DetectionList {
                detections: vec![
                    det(0, 0.0, 0.0, 10.0, 10.0, 0.9),
                    det(1, 0.0, 0.0, 10.0, 10.0, 0.9),
                ],
            },
        ))
}

/// A reference NMS implementation.  Not intended as the fast
/// path — it's the yardstick every implementation under test
/// runs against.  Public so callers can drive their suite
/// against this to sanity-check the suite itself.
pub fn reference_nms(input: &NmsInput) -> DetectionList {
    let mut sorted: Vec<Detection> = input.detections.detections.clone();
    sorted.sort_by(|a, b| {
        b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut kept: Vec<Detection> = Vec::new();
    for cand in sorted {
        let overlaps = kept.iter().any(|k| {
            k.class_id == cand.class_id && k.bbox.iou(&cand.bbox) >= input.iou_threshold
        });
        if !overlaps {
            kept.push(cand);
        }
    }
    DetectionList { detections: kept }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oracle::DetectionListOracle;
    use cognition_pipeline_conformance::run_suite;

    #[test]
    fn reference_impl_passes_the_suite() {
        let suite = nms_suite();
        let oracle = DetectionListOracle::default();
        let report = run_suite(&suite, reference_nms, &oracle);
        assert!(
            report.all_passed(),
            "reference NMS should pass every case; got: {:?}",
            report,
        );
        assert_eq!(report.total(), 7);
    }

    #[test]
    fn broken_impl_fails_at_least_one_case() {
        // A "broken NMS" that returns the input verbatim
        // without suppression.
        let suite = nms_suite();
        let oracle = DetectionListOracle::default();
        let report = run_suite(&suite, |input: &NmsInput| input.detections.clone(), &oracle);
        assert!(
            !report.all_passed(),
            "identity-NMS should fail the overlap suppression cases",
        );
        // The two overlap-dropping cases should fail.
        let failed = report.failed();
        assert!(failed >= 2, "expected ≥2 failures, got {failed}");
    }

    #[test]
    fn suite_has_the_seven_named_cases() {
        let suite = nms_suite();
        assert_eq!(suite.cases.len(), 7);
        assert_eq!(suite.cases[0].name, "empty-in-empty-out");
        assert_eq!(suite.cases[6].name, "different-classes-no-suppression");
    }
}
