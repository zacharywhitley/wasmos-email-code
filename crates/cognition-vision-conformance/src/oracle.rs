//! [`DetectionListOracle`] — a domain-specific oracle that
//! compares two [`DetectionList`]s modulo per-detection
//! IoU-based matching.
//!
//! An implementation's NMS output might reorder detections or
//! shift bbox coordinates by a small amount; strict structural
//! equality would fail on either.  The oracle:
//!
//! 1. Both lists must have the same length.
//! 2. Every expected detection must have a matching actual
//!    detection: same `class_id`, IoU ≥ `iou_threshold`, and
//!    `score` within a per-case tolerance (default ε=0.01).
//! 3. Score-ordering isn't required — matching runs by nearest
//!    IoU per expected entry.

use cognition_pipeline_conformance::Oracle;
use cognition_vision::{Classification, ClassificationList, Detection, DetectionList};

/// Domain-specific oracle for detection-list comparison.
pub struct DetectionListOracle {
    /// Minimum IoU required to consider an actual detection a
    /// match for an expected one.  Default: 0.95.  Callers
    /// wanting stricter / looser matching set this at
    /// construction.
    pub iou_threshold: f32,
    /// Maximum allowed `score` difference between matched
    /// detections.  Default: 0.01.
    pub score_epsilon: f32,
}

impl Default for DetectionListOracle {
    fn default() -> Self {
        Self {
            iou_threshold: 0.95,
            score_epsilon: 0.01,
        }
    }
}

impl Oracle<DetectionList> for DetectionListOracle {
    fn matches(
        &self,
        expected: &DetectionList,
        actual: &DetectionList,
        tolerance: Option<f32>,
    ) -> bool {
        if expected.detections.len() != actual.detections.len() {
            return false;
        }
        let iou_threshold = tolerance.unwrap_or(self.iou_threshold);
        // Match each expected against the best-IoU actual with
        // matching class_id.  Once matched, an actual can't
        // pair again.
        let mut matched = vec![false; actual.detections.len()];
        for e in &expected.detections {
            let best = find_best_match(e, &actual.detections, &matched, iou_threshold, self.score_epsilon);
            match best {
                Some(idx) => matched[idx] = true,
                None => return false,
            }
        }
        true
    }

    fn describe_mismatch(&self, expected: &DetectionList, actual: &DetectionList) -> String {
        if expected.detections.len() != actual.detections.len() {
            return format!(
                "detection-list length mismatch: expected={}, actual={}",
                expected.detections.len(),
                actual.detections.len(),
            );
        }
        // Find the first expected without a match to surface
        // it in the message.
        let mut matched = vec![false; actual.detections.len()];
        for e in &expected.detections {
            match find_best_match(
                e,
                &actual.detections,
                &matched,
                self.iou_threshold,
                self.score_epsilon,
            ) {
                Some(idx) => matched[idx] = true,
                None => {
                    return format!(
                        "expected detection class_id={} score={} not matched \
                         (iou_threshold={}, score_epsilon={})",
                        e.class_id, e.score, self.iou_threshold, self.score_epsilon,
                    );
                }
            }
        }
        "mismatch reason unknown".to_string()
    }
}

/// Oracle for [`ClassificationList`] comparison.  Compares
/// entries pairwise in returned order (unlike
/// [`DetectionListOracle`] which is order-invariant) since
/// classifier output is spec-defined to be descending by
/// score.  Score comparison uses a per-case tolerance;
/// class_id + label must match exactly.
pub struct ClassificationListOracle {
    /// Maximum allowed absolute score drift per entry.
    /// Default: 1e-4.
    pub score_epsilon: f32,
    /// When `true`, require descending-score order on the
    /// actual list.  Default: `true`.
    pub require_descending: bool,
}

impl Default for ClassificationListOracle {
    fn default() -> Self {
        Self {
            score_epsilon: 1e-4,
            require_descending: true,
        }
    }
}

impl Oracle<ClassificationList> for ClassificationListOracle {
    fn matches(
        &self,
        expected: &ClassificationList,
        actual: &ClassificationList,
        tolerance: Option<f32>,
    ) -> bool {
        if expected.classifications.len() != actual.classifications.len() {
            return false;
        }
        let eps = tolerance.unwrap_or(self.score_epsilon);
        if self.require_descending {
            for w in actual.classifications.windows(2) {
                if w[0].score < w[1].score {
                    return false;
                }
            }
        }
        expected
            .classifications
            .iter()
            .zip(actual.classifications.iter())
            .all(|(e, a)| {
                e.class_id == a.class_id
                    && e.label == a.label
                    && (e.score - a.score).abs() <= eps
            })
    }

    fn describe_mismatch(
        &self,
        expected: &ClassificationList,
        actual: &ClassificationList,
    ) -> String {
        if expected.classifications.len() != actual.classifications.len() {
            return format!(
                "classification-list length mismatch: expected={}, actual={}",
                expected.classifications.len(),
                actual.classifications.len(),
            );
        }
        if self.require_descending {
            for (i, w) in actual.classifications.windows(2).enumerate() {
                if w[0].score < w[1].score {
                    return format!(
                        "actual entry {} score {} < entry {} score {} — must be descending",
                        i, w[0].score, i + 1, w[1].score,
                    );
                }
            }
        }
        for (i, (e, a)) in expected
            .classifications
            .iter()
            .zip(actual.classifications.iter())
            .enumerate()
        {
            if e.class_id != a.class_id {
                return format!(
                    "entry {i} class_id mismatch: expected={}, actual={}",
                    e.class_id, a.class_id,
                );
            }
            if e.label != a.label {
                return format!(
                    "entry {i} label mismatch: expected={:?}, actual={:?}",
                    e.label, a.label,
                );
            }
            if (e.score - a.score).abs() > self.score_epsilon {
                return format!(
                    "entry {i} score mismatch: expected={}, actual={}, |Δ|={}",
                    e.score, a.score, (e.score - a.score).abs(),
                );
            }
        }
        "mismatch reason unknown".to_string()
    }
}

fn find_best_match(
    expected: &Detection,
    actuals: &[Detection],
    matched: &[bool],
    iou_threshold: f32,
    score_epsilon: f32,
) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (i, a) in actuals.iter().enumerate() {
        if matched[i] {
            continue;
        }
        if a.class_id != expected.class_id {
            continue;
        }
        if (a.score - expected.score).abs() > score_epsilon {
            continue;
        }
        let iou = expected.bbox.iou(&a.bbox);
        if iou < iou_threshold {
            continue;
        }
        best = match best {
            Some((_, prev_iou)) if prev_iou >= iou => best,
            _ => Some((i, iou)),
        };
    }
    best.map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_vision::BoundingBox;

    fn det(cls: u32, x: f32, y: f32, score: f32) -> Detection {
        Detection {
            bbox: BoundingBox {
                x, y, width: 10.0, height: 10.0, confidence: score,
            },
            class_id: cls,
            label: String::new(),
            score,
        }
    }

    #[test]
    fn identical_lists_match() {
        let a = DetectionList {
            detections: vec![det(0, 0.0, 0.0, 0.9), det(1, 20.0, 20.0, 0.8)],
        };
        let oracle = DetectionListOracle::default();
        assert!(oracle.matches(&a, &a, None));
    }

    #[test]
    fn reordered_lists_still_match() {
        let a = DetectionList {
            detections: vec![det(0, 0.0, 0.0, 0.9), det(1, 20.0, 20.0, 0.8)],
        };
        let b = DetectionList {
            detections: vec![det(1, 20.0, 20.0, 0.8), det(0, 0.0, 0.0, 0.9)],
        };
        let oracle = DetectionListOracle::default();
        assert!(oracle.matches(&a, &b, None));
    }

    #[test]
    fn length_mismatch_fails() {
        let a = DetectionList { detections: vec![det(0, 0.0, 0.0, 0.9)] };
        let b = DetectionList { detections: Vec::new() };
        let oracle = DetectionListOracle::default();
        assert!(!oracle.matches(&a, &b, None));
    }

    #[test]
    fn class_id_mismatch_fails() {
        let a = DetectionList { detections: vec![det(0, 0.0, 0.0, 0.9)] };
        let b = DetectionList { detections: vec![det(1, 0.0, 0.0, 0.9)] };
        let oracle = DetectionListOracle::default();
        assert!(!oracle.matches(&a, &b, None));
    }

    #[test]
    fn score_drift_beyond_epsilon_fails() {
        let a = DetectionList { detections: vec![det(0, 0.0, 0.0, 0.9)] };
        let b = DetectionList { detections: vec![det(0, 0.0, 0.0, 0.5)] };
        let oracle = DetectionListOracle::default();
        assert!(!oracle.matches(&a, &b, None));
    }

    fn cls(id: u32, label: &str, score: f32) -> Classification {
        Classification {
            class_id: id,
            label: label.into(),
            score,
        }
    }

    #[test]
    fn classification_identical_lists_match() {
        let a = ClassificationList {
            classifications: vec![cls(1, "dog", 0.9), cls(0, "cat", 0.5)],
        };
        let oracle = ClassificationListOracle::default();
        assert!(oracle.matches(&a, &a, None));
    }

    #[test]
    fn classification_out_of_descending_order_fails() {
        // Actual list has score 0.5 before 0.9 — violates the
        // descending-score contract.
        let expected = ClassificationList {
            classifications: vec![cls(1, "dog", 0.9), cls(0, "cat", 0.5)],
        };
        let actual = ClassificationList {
            classifications: vec![cls(0, "cat", 0.5), cls(1, "dog", 0.9)],
        };
        let oracle = ClassificationListOracle::default();
        assert!(!oracle.matches(&expected, &actual, None));
    }

    #[test]
    fn classification_label_mismatch_fails() {
        let a = ClassificationList {
            classifications: vec![cls(0, "cat", 0.9)],
        };
        let b = ClassificationList {
            classifications: vec![cls(0, "kitten", 0.9)],
        };
        let oracle = ClassificationListOracle::default();
        assert!(!oracle.matches(&a, &b, None));
    }

    #[test]
    fn classification_class_id_mismatch_fails() {
        let a = ClassificationList {
            classifications: vec![cls(0, "cat", 0.9)],
        };
        let b = ClassificationList {
            classifications: vec![cls(1, "cat", 0.9)],
        };
        let oracle = ClassificationListOracle::default();
        assert!(!oracle.matches(&a, &b, None));
    }

    #[test]
    fn classification_score_within_epsilon_matches() {
        let a = ClassificationList {
            classifications: vec![cls(0, "cat", 0.9)],
        };
        let b = ClassificationList {
            classifications: vec![cls(0, "cat", 0.9 + 1e-5)],
        };
        let oracle = ClassificationListOracle::default();
        assert!(oracle.matches(&a, &b, None));
    }

    #[test]
    fn classification_descending_check_can_be_disabled() {
        let expected = ClassificationList {
            classifications: vec![cls(0, "cat", 0.5), cls(1, "dog", 0.9)],
        };
        let actual = ClassificationList {
            classifications: vec![cls(0, "cat", 0.5), cls(1, "dog", 0.9)],
        };
        let oracle = ClassificationListOracle {
            require_descending: false,
            score_epsilon: 1e-4,
        };
        assert!(oracle.matches(&expected, &actual, None));
    }
}
