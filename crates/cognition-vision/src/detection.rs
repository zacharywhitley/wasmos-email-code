//! [`Detection`] and [`DetectionList`] — object-detector output.
//!
//! One detection carries an axis-aligned [`BoundingBox`] plus the
//! detector's class prediction (numeric id + human-readable
//! label) and score.  `DetectionList` is the vector edge type
//! detectors emit; per-instance downstream stages consume
//! [`Detection`].

use crate::bbox::BoundingBox;

/// One object-detector hit.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Detection {
    /// Location + confidence of the hit.
    pub bbox: BoundingBox,
    /// Numeric class id — the detector's argmax over its label
    /// space.  Stable within a single model, meaningless across
    /// models.
    pub class_id: u32,
    /// Human-readable class label from the model's label map.
    /// May be empty when the detector doesn't ship a label map.
    pub label: String,
    /// Class-conditional confidence in `[0.0, 1.0]`.  Separate
    /// from `bbox.confidence` — the two collapse into one only
    /// when the detector was trained single-class.
    pub score: f32,
}

impl Detection {
    /// Build the [`TypeTag`] representing a single-detection edge
    /// (feature-gated: `pipeline-types`).
    #[cfg(feature = "pipeline-types")]
    pub fn type_tag() -> cognition_pipeline_types::TypeTag {
        cognition_pipeline_types::TypeTag::new(
            crate::PACKAGE,
            crate::INTERFACE,
            "detection",
        )
    }
}

/// A vector of detections — the standard detector output edge.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DetectionList {
    /// The detections, in detector-defined order (typically
    /// descending confidence after NMS).
    pub detections: Vec<Detection>,
}

impl DetectionList {
    /// Build the [`TypeTag`] representing a detection-list edge.
    #[cfg(feature = "pipeline-types")]
    pub fn type_tag() -> cognition_pipeline_types::TypeTag {
        cognition_pipeline_types::TypeTag::new(
            crate::PACKAGE,
            crate::INTERFACE,
            "detection-list",
        )
    }

    /// Filter in place, dropping every detection whose score is
    /// below `threshold`.  Used by the classic `filter-detections`
    /// stage after decode.
    pub fn threshold(&mut self, threshold: f32) {
        self.detections.retain(|d| d.score >= threshold);
    }

    /// Sort descending by score.  Called by NMS-family stages
    /// before greedy suppression.
    pub fn sort_by_score_desc(&mut self) {
        self.detections
            .sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn det(score: f32) -> Detection {
        Detection {
            bbox: BoundingBox { x: 0.0, y: 0.0, width: 1.0, height: 1.0, confidence: score },
            class_id: 0,
            label: String::new(),
            score,
        }
    }

    #[test]
    fn threshold_drops_below_cutoff() {
        let mut list = DetectionList {
            detections: vec![det(0.1), det(0.5), det(0.9)],
        };
        list.threshold(0.5);
        assert_eq!(list.detections.len(), 2);
        assert!(list.detections.iter().all(|d| d.score >= 0.5));
    }

    #[test]
    fn sort_orders_by_descending_score() {
        let mut list = DetectionList {
            detections: vec![det(0.1), det(0.9), det(0.5)],
        };
        list.sort_by_score_desc();
        assert_eq!(list.detections[0].score, 0.9);
        assert_eq!(list.detections[2].score, 0.1);
    }
}
