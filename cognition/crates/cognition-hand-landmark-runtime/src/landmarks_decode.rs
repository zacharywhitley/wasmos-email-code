//! Landmark decode.  Mirrors the
//! `tegmentum:cognition-vision@1.0.0/landmarks-decode` WIT
//! interface.
//!
//! Applies z-scale normalization to a raw model-output
//! landmark list.  MediaPipe hand-landmark emits z in
//! image-relative units; a caller typically re-scales by the
//! bounding-box width to get metric depth.

use cognition_vision::{Landmark, LandmarkList};

/// Decode / normalize the raw model output.  Multiplies every
/// keypoint's z coordinate by `z_scale`.  Visibility, x, y all
/// pass through unchanged.
pub fn run(input: LandmarkList, z_scale: f32) -> LandmarkList {
    let landmarks = input
        .landmarks
        .into_iter()
        .map(|lm| Landmark {
            x: lm.x,
            y: lm.y,
            z: lm.z * z_scale,
            visibility: lm.visibility,
        })
        .collect();
    LandmarkList { landmarks }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn z_scale_multiplies_every_z_coordinate() {
        let input = LandmarkList {
            landmarks: vec![
                Landmark {
                    x: 0.1,
                    y: 0.2,
                    z: 0.5,
                    visibility: 1.0,
                },
                Landmark {
                    x: 0.3,
                    y: 0.4,
                    z: -0.5,
                    visibility: 0.5,
                },
            ],
        };
        let out = run(input, 2.0);
        assert!((out.landmarks[0].z - 1.0).abs() < 1e-6);
        assert!((out.landmarks[1].z - (-1.0)).abs() < 1e-6);
        // x, y, visibility unchanged.
        assert!((out.landmarks[0].x - 0.1).abs() < 1e-6);
        assert!((out.landmarks[0].visibility - 1.0).abs() < 1e-6);
    }

    #[test]
    fn identity_scale_is_noop() {
        let input = LandmarkList {
            landmarks: vec![Landmark {
                x: 0.5,
                y: 0.5,
                z: 0.5,
                visibility: 0.8,
            }],
        };
        let out = run(input.clone(), 1.0);
        assert_eq!(out.landmarks[0], input.landmarks[0]);
    }

    #[test]
    fn zero_scale_zeroes_z_axis() {
        let input = LandmarkList {
            landmarks: vec![Landmark {
                x: 0.5,
                y: 0.5,
                z: 42.0,
                visibility: 1.0,
            }],
        };
        let out = run(input, 0.0);
        assert!(out.landmarks[0].z.abs() < 1e-6);
    }
}
