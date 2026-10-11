//! Temporal smoothing / re-identification across frames.
//! Mirrors the `tegmentum:cognition-vision@1.0.0/tracker`
//! WIT interface + a stateful sibling for callers that hold
//! the smoothing state themselves.

use cognition_vision::{Landmark, LandmarkList};

/// Stateless one-shot: passthrough with the smoothing factor
/// applied against the input itself as a null-op reference.
/// Real deployments call [`run_stateful`] with a running
/// previous frame to get useful smoothing.
///
/// Kept for the stateless-WIT-interface parity.  Callers who
/// don't hold state get an unmodified return.
pub fn run(input: LandmarkList, _smoothing_factor: f32) -> LandmarkList {
    input
}

/// Stateful smoothing: takes the previous smoothed frame's
/// landmarks + the current raw frame, returns the new smoothed
/// output.  `smoothing_factor` in `[0.0, 1.0]`:
/// - 0.0 → no smoothing (input passes through)
/// - 1.0 → infinite lag (previous frame wins)
///
/// Called every frame with the *previous smoothed output* as
/// `previous` — that's the recurrence relation MediaPipe's
/// tracker uses.
///
/// When `previous` has a different landmark count than
/// `current`, the smoothing skips (returns `current` verbatim)
/// — the tracker has lost its reference and re-anchors on the
/// current frame.
pub fn run_stateful(
    previous: &LandmarkList,
    current: LandmarkList,
    smoothing_factor: f32,
) -> LandmarkList {
    let s = smoothing_factor.clamp(0.0, 1.0);
    if previous.landmarks.len() != current.landmarks.len() {
        return current;
    }
    let landmarks = previous
        .landmarks
        .iter()
        .zip(current.landmarks.iter())
        .map(|(p, c)| Landmark {
            x: s * p.x + (1.0 - s) * c.x,
            y: s * p.y + (1.0 - s) * c.y,
            z: s * p.z + (1.0 - s) * c.z,
            visibility: s * p.visibility + (1.0 - s) * c.visibility,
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

    #[test]
    fn zero_smoothing_returns_current_verbatim() {
        let prev = LandmarkList {
            landmarks: vec![point(1.0, 1.0)],
        };
        let curr = LandmarkList {
            landmarks: vec![point(5.0, 5.0)],
        };
        let out = run_stateful(&prev, curr, 0.0);
        assert!((out.landmarks[0].x - 5.0).abs() < 1e-6);
        assert!((out.landmarks[0].y - 5.0).abs() < 1e-6);
    }

    #[test]
    fn full_smoothing_returns_previous_verbatim() {
        let prev = LandmarkList {
            landmarks: vec![point(1.0, 1.0)],
        };
        let curr = LandmarkList {
            landmarks: vec![point(5.0, 5.0)],
        };
        let out = run_stateful(&prev, curr, 1.0);
        assert!((out.landmarks[0].x - 1.0).abs() < 1e-6);
        assert!((out.landmarks[0].y - 1.0).abs() < 1e-6);
    }

    #[test]
    fn half_smoothing_returns_midpoint() {
        let prev = LandmarkList {
            landmarks: vec![point(0.0, 0.0)],
        };
        let curr = LandmarkList {
            landmarks: vec![point(10.0, 10.0)],
        };
        let out = run_stateful(&prev, curr, 0.5);
        assert!((out.landmarks[0].x - 5.0).abs() < 1e-6);
        assert!((out.landmarks[0].y - 5.0).abs() < 1e-6);
    }

    #[test]
    fn count_mismatch_returns_current_unchanged() {
        // Tracker re-anchors when landmark counts differ.
        let prev = LandmarkList {
            landmarks: vec![point(0.0, 0.0)],
        };
        let curr = LandmarkList {
            landmarks: vec![point(1.0, 1.0), point(2.0, 2.0)],
        };
        let out = run_stateful(&prev, curr, 0.5);
        assert_eq!(out.landmarks.len(), 2);
        assert!((out.landmarks[0].x - 1.0).abs() < 1e-6);
    }

    #[test]
    fn stateless_run_is_a_passthrough() {
        let curr = LandmarkList {
            landmarks: vec![point(7.0, 8.0)],
        };
        let out = run(curr, 0.5);
        assert!((out.landmarks[0].x - 7.0).abs() < 1e-6);
        assert!((out.landmarks[0].y - 8.0).abs() < 1e-6);
    }
}
