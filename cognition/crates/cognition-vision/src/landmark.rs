//! [`Landmark`] and [`LandmarkList`] — keypoint-detector output.
//!
//! Landmarks are point-shape estimates: an `(x, y)` in image or
//! normalized coordinates, plus an optional `z` depth axis for
//! 3D-landmark detectors (MediaPipe hand / pose / face graphs
//! emit z-augmented landmarks even for 2D images).  `visibility`
//! is a `[0.0, 1.0]` estimate the detector attaches per keypoint
//! — useful for downstream renderers to skip occluded points.

/// One keypoint estimate.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Landmark {
    /// X coordinate — pixel space or normalized `[0.0, 1.0]`,
    /// carrier-defined via the [`TypeTag`] semantic-metadata
    /// rider.
    ///
    /// [`TypeTag`]: cognition_pipeline_types::TypeTag
    pub x: f32,
    /// Y coordinate.
    pub y: f32,
    /// Z coordinate — depth axis for 3D-landmark detectors.
    /// Convention: negative = closer to camera, positive =
    /// further away.  `0.0` when the detector is 2D-only.
    pub z: f32,
    /// Confidence in `[0.0, 1.0]` that this keypoint is visible
    /// on the input image (occluded points are still emitted, with
    /// low visibility, so downstream renderers can skip them).
    pub visibility: f32,
}

impl Landmark {
    /// Build the [`TypeTag`] representing a single-landmark edge
    /// (feature-gated: `pipeline-types`).
    ///
    /// [`TypeTag`]: cognition_pipeline_types::TypeTag
    #[cfg(feature = "pipeline-types")]
    pub fn type_tag() -> cognition_pipeline_types::TypeTag {
        cognition_pipeline_types::TypeTag::new(
            crate::PACKAGE,
            crate::INTERFACE,
            "landmark",
        )
    }
}

/// A per-instance landmark set — the standard keypoint-detector
/// output edge.  Order is model-defined (MediaPipe hand: 21
/// points; pose: 33; face mesh: 468).
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LandmarkList {
    /// Keypoints in the model's canonical topology order.
    pub landmarks: Vec<Landmark>,
}

impl LandmarkList {
    /// Build the [`TypeTag`] for a landmark-list edge.
    #[cfg(feature = "pipeline-types")]
    pub fn type_tag() -> cognition_pipeline_types::TypeTag {
        cognition_pipeline_types::TypeTag::new(
            crate::PACKAGE,
            crate::INTERFACE,
            "landmark-list",
        )
    }

    /// Count of keypoints — cheap sanity check for consumers
    /// that expect a specific model topology.
    pub fn len(&self) -> usize {
        self.landmarks.len()
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> bool {
        self.landmarks.is_empty()
    }

    /// The axis-aligned bounding box tight around every keypoint.
    /// Returns `None` on an empty list.  Used by
    /// `LandmarksToDetectionCalculator` and callers that need to
    /// derive an RoI from a landmark set.
    pub fn tight_bbox(&self) -> Option<crate::BoundingBox> {
        let mut it = self.landmarks.iter();
        let first = it.next()?;
        let mut min_x = first.x;
        let mut min_y = first.y;
        let mut max_x = first.x;
        let mut max_y = first.y;
        for l in it {
            min_x = min_x.min(l.x);
            min_y = min_y.min(l.y);
            max_x = max_x.max(l.x);
            max_y = max_y.max(l.y);
        }
        Some(crate::BoundingBox {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
            confidence: 1.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lm(x: f32, y: f32) -> Landmark {
        Landmark { x, y, z: 0.0, visibility: 1.0 }
    }

    #[test]
    fn empty_list_has_no_bbox() {
        let l = LandmarkList::default();
        assert!(l.is_empty());
        assert!(l.tight_bbox().is_none());
    }

    #[test]
    fn tight_bbox_covers_every_point() {
        let l = LandmarkList {
            landmarks: vec![lm(1.0, 2.0), lm(4.0, 6.0), lm(2.0, 3.0)],
        };
        let b = l.tight_bbox().unwrap();
        assert_eq!(b.x, 1.0);
        assert_eq!(b.y, 2.0);
        assert_eq!(b.width, 3.0);
        assert_eq!(b.height, 4.0);
    }
}
