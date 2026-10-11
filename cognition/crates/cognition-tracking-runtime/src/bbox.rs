//! Axis-aligned bounding-box + intersection-over-union.

/// A source-image-space axis-aligned bounding box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BBox {
    /// Left edge (x-min).
    pub x: f32,
    /// Top edge (y-min).
    pub y: f32,
    /// Width along +x.
    pub width: f32,
    /// Height along +y.
    pub height: f32,
}

impl BBox {
    /// Build from `(x, y, w, h)` corners.
    pub fn xywh(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Build from a `(cx, cy, aspect, height)` measurement —
    /// the Kalman filter's projection to detection space.
    pub fn from_center_ah(cx: f32, cy: f32, aspect: f32, height: f32) -> Self {
        let width = aspect * height;
        Self {
            x: cx - width * 0.5,
            y: cy - height * 0.5,
            width,
            height,
        }
    }

    /// Center point `(cx, cy)`.
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    /// Aspect ratio `w / h`.  Returns `0.0` when `height == 0`
    /// (degenerate box).
    pub fn aspect(&self) -> f32 {
        if self.height > 0.0 {
            self.width / self.height
        } else {
            0.0
        }
    }

    /// Box area.
    pub fn area(&self) -> f32 {
        self.width.max(0.0) * self.height.max(0.0)
    }

    /// Right edge (x-max).
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    /// Bottom edge (y-max).
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Intersection area of two boxes.
    pub fn intersection_area(&self, other: &BBox) -> f32 {
        let x1 = self.x.max(other.x);
        let y1 = self.y.max(other.y);
        let x2 = self.right().min(other.right());
        let y2 = self.bottom().min(other.bottom());
        let w = (x2 - x1).max(0.0);
        let h = (y2 - y1).max(0.0);
        w * h
    }

    /// Union area of two boxes.
    pub fn union_area(&self, other: &BBox) -> f32 {
        self.area() + other.area() - self.intersection_area(other)
    }

    /// Intersection-over-union.  `0.0` for disjoint or
    /// degenerate boxes.
    pub fn iou(&self, other: &BBox) -> f32 {
        let inter = self.intersection_area(other);
        let union = self.union_area(other);
        if union > 0.0 {
            inter / union
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iou_of_identical_boxes_is_one() {
        let b = BBox::xywh(0.0, 0.0, 10.0, 10.0);
        assert!((b.iou(&b) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn iou_of_disjoint_boxes_is_zero() {
        let a = BBox::xywh(0.0, 0.0, 10.0, 10.0);
        let b = BBox::xywh(20.0, 20.0, 10.0, 10.0);
        assert!(a.iou(&b).abs() < 1e-6);
    }

    #[test]
    fn iou_of_touching_boxes_is_zero() {
        // Share an edge but no area.
        let a = BBox::xywh(0.0, 0.0, 10.0, 10.0);
        let b = BBox::xywh(10.0, 0.0, 10.0, 10.0);
        assert!(a.iou(&b).abs() < 1e-6);
    }

    #[test]
    fn iou_of_half_overlap_is_a_third() {
        let a = BBox::xywh(0.0, 0.0, 10.0, 10.0);
        let b = BBox::xywh(5.0, 0.0, 10.0, 10.0);
        // Intersection: 5x10 = 50.  Union: 100 + 100 - 50 =
        // 150.  IoU = 50/150 = 1/3.
        assert!((a.iou(&b) - 1.0 / 3.0).abs() < 1e-6);
    }

    #[test]
    fn iou_of_contained_box_is_ratio() {
        let outer = BBox::xywh(0.0, 0.0, 10.0, 10.0);
        let inner = BBox::xywh(2.0, 2.0, 4.0, 4.0);
        // Intersection: inner area = 16.  Union: 100.  IoU:
        // 16/100 = 0.16.
        assert!((outer.iou(&inner) - 0.16).abs() < 1e-6);
    }

    #[test]
    fn center_returns_midpoint() {
        let b = BBox::xywh(10.0, 20.0, 4.0, 6.0);
        assert_eq!(b.center(), (12.0, 23.0));
    }

    #[test]
    fn aspect_is_width_over_height() {
        let b = BBox::xywh(0.0, 0.0, 30.0, 10.0);
        assert!((b.aspect() - 3.0).abs() < 1e-6);
    }

    #[test]
    fn from_center_ah_round_trips_via_center_and_aspect() {
        let b = BBox::from_center_ah(50.0, 60.0, 2.0, 20.0);
        assert!((b.center().0 - 50.0).abs() < 1e-6);
        assert!((b.center().1 - 60.0).abs() < 1e-6);
        assert!((b.aspect() - 2.0).abs() < 1e-6);
        assert!((b.height - 20.0).abs() < 1e-6);
    }

    #[test]
    fn degenerate_boxes_yield_zero_area_and_iou() {
        let empty = BBox::xywh(0.0, 0.0, 0.0, 0.0);
        assert_eq!(empty.area(), 0.0);
        let other = BBox::xywh(0.0, 0.0, 10.0, 10.0);
        assert_eq!(empty.iou(&other), 0.0);
    }
}
