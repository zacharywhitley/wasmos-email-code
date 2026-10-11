//! Landmark coordinate mapping.  Mirrors the
//! `tegmentum:cognition-vision@1.0.0/coord-map` WIT interface.
//!
//! Projects normalized-space landmarks (typically `[0.0, 1.0]`
//! on the RoI crop) back into source-image pixel coordinates
//! using the bounding box that produced the crop.

use cognition_vision::{BoundingBox, Landmark, LandmarkList};

/// Project every keypoint's `(x, y)` from RoI-normalized
/// `[0.0, 1.0]` coordinates to source-image pixel coordinates
/// using `anchor` (the box that produced the RoI crop).
///
/// The z axis and visibility passthrough unchanged (z is
/// image-relative depth; anchor rescaling doesn't affect it).
pub fn run(input: LandmarkList, anchor: &BoundingBox) -> LandmarkList {
    let landmarks = input
        .landmarks
        .into_iter()
        .map(|lm| Landmark {
            x: anchor.x + lm.x * anchor.width,
            y: anchor.y + lm.y * anchor.height,
            z: lm.z,
            visibility: lm.visibility,
        })
        .collect();
    LandmarkList { landmarks }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(x: f32, y: f32) -> Landmark {
        Landmark {
            x,
            y,
            z: 0.0,
            visibility: 1.0,
        }
    }

    fn anchor() -> BoundingBox {
        BoundingBox {
            x: 100.0,
            y: 200.0,
            width: 50.0,
            height: 50.0,
            confidence: 0.9,
        }
    }

    #[test]
    fn origin_in_normalized_lands_on_anchor_top_left() {
        let input = LandmarkList {
            landmarks: vec![point(0.0, 0.0)],
        };
        let out = run(input, &anchor());
        assert!((out.landmarks[0].x - 100.0).abs() < 1e-6);
        assert!((out.landmarks[0].y - 200.0).abs() < 1e-6);
    }

    #[test]
    fn one_in_normalized_lands_on_anchor_bottom_right() {
        let input = LandmarkList {
            landmarks: vec![point(1.0, 1.0)],
        };
        let out = run(input, &anchor());
        assert!((out.landmarks[0].x - 150.0).abs() < 1e-6);
        assert!((out.landmarks[0].y - 250.0).abs() < 1e-6);
    }

    #[test]
    fn midpoint_lands_on_anchor_center() {
        let input = LandmarkList {
            landmarks: vec![point(0.5, 0.5)],
        };
        let out = run(input, &anchor());
        assert!((out.landmarks[0].x - 125.0).abs() < 1e-6);
        assert!((out.landmarks[0].y - 225.0).abs() < 1e-6);
    }

    #[test]
    fn z_and_visibility_passthrough_unchanged() {
        let input = LandmarkList {
            landmarks: vec![Landmark {
                x: 0.5,
                y: 0.5,
                z: -0.3,
                visibility: 0.7,
            }],
        };
        let out = run(input, &anchor());
        assert!((out.landmarks[0].z - (-0.3)).abs() < 1e-6);
        assert!((out.landmarks[0].visibility - 0.7).abs() < 1e-6);
    }

    #[test]
    fn multi_keypoint_input_produces_matching_output_length() {
        let input = LandmarkList {
            landmarks: (0..21).map(|i| point(i as f32 * 0.05, 0.5)).collect(),
        };
        let out = run(input, &anchor());
        assert_eq!(out.landmarks.len(), 21);
    }
}
