//! [`BoundingBox`] — an axis-aligned rectangle plus a confidence
//! score (§9 spec example).
//!
//! Coordinates are stored as `f32` so they can carry normalized
//! `[0.0, 1.0]` values or pixel-space values interchangeably; the
//! choice is a semantic-metadata attribute on the [`TypeTag`] this
//! record is stamped with, not a structural one.
//!
//! [`TypeTag`]: cognition_pipeline_types::TypeTag

/// An axis-aligned rectangle with an associated detection score.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BoundingBox {
    /// Left edge (small x).
    pub x: f32,
    /// Top edge (small y).
    pub y: f32,
    /// Width along +x.  Non-negative.
    pub width: f32,
    /// Height along +y.  Non-negative.
    pub height: f32,
    /// Detector confidence in `[0.0, 1.0]`; carrier for downstream
    /// filter thresholds.
    pub confidence: f32,
}

impl BoundingBox {
    /// Right edge (`x + width`).
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    /// Bottom edge (`y + height`).
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Center point `(cx, cy)`.
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    /// Area — for IoU / NMS callers.
    pub fn area(&self) -> f32 {
        self.width * self.height
    }

    /// Intersection area with `other`; zero when disjoint.  Used
    /// by NMS calculators — kept here rather than in a separate
    /// helper crate so downstream vision pipelines don't need to
    /// re-implement the standard geometry.
    pub fn intersection_area(&self, other: &Self) -> f32 {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        let w = (x1 - x0).max(0.0);
        let h = (y1 - y0).max(0.0);
        w * h
    }

    /// Standard intersection-over-union.  Returns `0.0` if either
    /// box is degenerate (zero area).
    pub fn iou(&self, other: &Self) -> f32 {
        let inter = self.intersection_area(other);
        let denom = self.area() + other.area() - inter;
        if denom <= 0.0 { 0.0 } else { inter / denom }
    }

    /// Build the [`TypeTag`] representing a `BoundingBox` edge in
    /// a pipeline graph (feature-gated: `pipeline-types`).
    #[cfg(feature = "pipeline-types")]
    pub fn type_tag() -> cognition_pipeline_types::TypeTag {
        cognition_pipeline_types::TypeTag::new(
            crate::PACKAGE,
            crate::INTERFACE,
            "bounding-box",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn center_and_area() {
        let b = BoundingBox {
            x: 1.0,
            y: 2.0,
            width: 4.0,
            height: 6.0,
            confidence: 0.9,
        };
        assert_eq!(b.center(), (3.0, 5.0));
        assert_eq!(b.area(), 24.0);
        assert_eq!(b.right(), 5.0);
        assert_eq!(b.bottom(), 8.0);
    }

    #[test]
    fn identical_boxes_have_iou_1() {
        let b = BoundingBox { x: 0.0, y: 0.0, width: 2.0, height: 2.0, confidence: 1.0 };
        assert!((b.iou(&b) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn disjoint_boxes_have_iou_0() {
        let a = BoundingBox { x: 0.0, y: 0.0, width: 1.0, height: 1.0, confidence: 1.0 };
        let b = BoundingBox { x: 5.0, y: 5.0, width: 1.0, height: 1.0, confidence: 1.0 };
        assert_eq!(a.iou(&b), 0.0);
    }

    #[test]
    fn partial_overlap_iou() {
        let a = BoundingBox { x: 0.0, y: 0.0, width: 2.0, height: 2.0, confidence: 1.0 };
        let b = BoundingBox { x: 1.0, y: 1.0, width: 2.0, height: 2.0, confidence: 1.0 };
        // intersection 1x1 = 1, union = 4 + 4 - 1 = 7, iou = 1/7
        assert!((a.iou(&b) - 1.0 / 7.0).abs() < 1e-6);
    }
}
