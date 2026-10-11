//! SORT-family 8-state constant-velocity Kalman filter.
//!
//! State: `[cx, cy, a, h, dcx, dcy, da, dh]` where `a = w/h`.
//! Measurement: `[cx, cy, a, h]`.
//!
//! Follows the reference SORT parameters:
//! * `std_weight_position = 1/20` — position measurement /
//!   process noise scales with height.
//! * `std_weight_velocity = 1/160` — velocity process noise
//!   scales with height.
//! * Aspect + aspect-velocity std stay small (1e-2) — aspect
//!   ratio changes slowly for typical objects.

use crate::bbox::BBox;

const STD_WEIGHT_POSITION: f32 = 1.0 / 20.0;
const STD_WEIGHT_VELOCITY: f32 = 1.0 / 160.0;
const ASPECT_STD_POSITION: f32 = 1e-2;
const ASPECT_STD_VELOCITY: f32 = 1e-5;

type Vec8 = [f32; 8];
type Mat88 = [[f32; 8]; 8];

/// 8-state constant-velocity Kalman filter.
///
/// Constructed from an initial detection; each subsequent frame
/// calls [`Self::predict`] then [`Self::update`] with the
/// associated detection.
#[derive(Debug, Clone)]
pub struct KalmanFilter {
    /// State mean vector.
    pub(crate) mean: Vec8,
    /// State covariance matrix.
    pub(crate) cov: Mat88,
}

impl KalmanFilter {
    /// Initialize from an initial detection box.  Velocity
    /// components start at zero; covariance is large on velocity
    /// dimensions (we don't know the object's motion yet) and
    /// moderate on position.
    pub fn new(bbox: &BBox) -> Self {
        let (cx, cy) = bbox.center();
        let a = bbox.aspect();
        let h = bbox.height;
        let mean = [cx, cy, a, h, 0.0, 0.0, 0.0, 0.0];

        // Initial covariance diagonal: 2x position std for
        // position; 10x velocity std for velocity.  Aspect
        // components use their own fixed stds.
        let sp = 2.0 * STD_WEIGHT_POSITION * h;
        let sv = 10.0 * STD_WEIGHT_VELOCITY * h;
        let diag = [
            sp * sp,
            sp * sp,
            ASPECT_STD_POSITION * ASPECT_STD_POSITION,
            sp * sp,
            sv * sv,
            sv * sv,
            ASPECT_STD_VELOCITY * ASPECT_STD_VELOCITY,
            sv * sv,
        ];
        let mut cov = [[0.0f32; 8]; 8];
        for i in 0..8 {
            cov[i][i] = diag[i];
        }
        Self { mean, cov }
    }

    /// Predict step — advance the state by one time step, add
    /// process noise to the covariance.
    ///
    /// The transition matrix `F` is identity + `dt` on the
    /// velocity columns.  `dt = 1` (per-frame stepping).
    pub fn predict(&mut self) {
        // mean_new = F * mean; F is identity + dt on the
        // position ↔ velocity coupling.  With dt = 1:
        // mean[i] += mean[i + 4] for i in 0..4.
        for i in 0..4 {
            self.mean[i] += self.mean[i + 4];
        }

        // cov_new = F * cov * F^T + Q.  F is I + N where N has
        // dt=1 on the (i, i+4) entries for i in 0..4.  Expanding:
        //   (I + N) * cov * (I + N)^T
        //   = cov + N*cov + cov*N^T + N*cov*N^T
        // In coordinates: for i, j in 0..8, F row i has:
        //   F[i][i] = 1; F[i][i+4] = 1 if i < 4; else 0
        // So (F * cov)[i][j] = cov[i][j] + (cov[i+4][j] if i<4 else 0)
        let mut f_cov = self.cov;
        for i in 0..4 {
            for j in 0..8 {
                f_cov[i][j] = self.cov[i][j] + self.cov[i + 4][j];
            }
        }
        // (f_cov * F^T)[i][j] = f_cov[i][j] + (f_cov[i][j+4] if j<4)
        let mut new_cov = f_cov;
        for i in 0..8 {
            for j in 0..4 {
                new_cov[i][j] = f_cov[i][j] + f_cov[i][j + 4];
            }
        }
        self.cov = new_cov;

        // Add process noise Q.  Diagonal; height-scaled for
        // position + velocity terms.
        let h = self.mean[3].max(1e-3);
        let sp = STD_WEIGHT_POSITION * h;
        let sv = STD_WEIGHT_VELOCITY * h;
        let q_diag = [
            sp * sp,
            sp * sp,
            ASPECT_STD_POSITION * ASPECT_STD_POSITION,
            sp * sp,
            sv * sv,
            sv * sv,
            ASPECT_STD_VELOCITY * ASPECT_STD_VELOCITY,
            sv * sv,
        ];
        for i in 0..8 {
            self.cov[i][i] += q_diag[i];
        }
    }

    /// Update step — fold in a detection measurement.
    ///
    /// Uses `H = [I4 | 0]` (project the position half of the
    /// state).  Innovation `y = z - H*mean`, Kalman gain
    /// `K = P * H^T * S^-1` where `S = H*P*H^T + R`.
    pub fn update(&mut self, bbox: &BBox) {
        let (cx, cy) = bbox.center();
        let a = bbox.aspect();
        let h = bbox.height;
        let z = [cx, cy, a, h];

        // Measurement noise R — same height-scaled shape as Q's
        // position block.
        let sp = STD_WEIGHT_POSITION * h.max(1e-3);
        let r_diag = [
            sp * sp,
            sp * sp,
            ASPECT_STD_POSITION * ASPECT_STD_POSITION,
            sp * sp,
        ];

        // Innovation covariance S = P[0..4, 0..4] + R.
        let mut s = [[0.0f32; 4]; 4];
        for i in 0..4 {
            for j in 0..4 {
                s[i][j] = self.cov[i][j];
            }
            s[i][i] += r_diag[i];
        }

        // Solve S * K^T = P[0..4, 0..8]^T via 4x4 inverse (S is
        // small; direct inversion is fine).
        let s_inv = invert_4x4(&s).unwrap_or_else(|| {
            // Fallback: nearly-singular S — use identity so the
            // update degenerates but doesn't panic.
            let mut i = [[0.0f32; 4]; 4];
            for k in 0..4 {
                i[k][k] = 1.0;
            }
            i
        });

        // Kalman gain K = P * H^T * S^-1.  H^T is 8x4 with I4 on
        // top; P * H^T is P[..][0..4].  Then multiply by s_inv.
        let mut k_gain = [[0.0f32; 4]; 8];
        for i in 0..8 {
            for j in 0..4 {
                let mut acc = 0.0f32;
                for k in 0..4 {
                    acc += self.cov[i][k] * s_inv[k][j];
                }
                k_gain[i][j] = acc;
            }
        }

        // Innovation y = z - H*mean.
        let y = [
            z[0] - self.mean[0],
            z[1] - self.mean[1],
            z[2] - self.mean[2],
            z[3] - self.mean[3],
        ];

        // mean_new = mean + K * y.
        for i in 0..8 {
            let mut acc = 0.0f32;
            for j in 0..4 {
                acc += k_gain[i][j] * y[j];
            }
            self.mean[i] += acc;
        }

        // cov_new = (I - K*H) * cov.  K*H is 8x8 with columns
        // 0..4 = K, columns 4..8 = 0.
        let mut kh = [[0.0f32; 8]; 8];
        for i in 0..8 {
            for j in 0..4 {
                kh[i][j] = k_gain[i][j];
            }
        }
        // (I - kh) * cov.
        let mut new_cov = [[0.0f32; 8]; 8];
        for i in 0..8 {
            for j in 0..8 {
                let mut acc = self.cov[i][j];
                for k in 0..8 {
                    acc -= kh[i][k] * self.cov[k][j];
                }
                new_cov[i][j] = acc;
            }
        }
        self.cov = new_cov;
    }

    /// Current predicted center + aspect + height.
    pub fn state(&self) -> (f32, f32, f32, f32) {
        (self.mean[0], self.mean[1], self.mean[2], self.mean[3])
    }

    /// Current predicted bounding box (projected via
    /// [`BBox::from_center_ah`]).
    pub fn bbox(&self) -> BBox {
        let (cx, cy, a, h) = self.state();
        BBox::from_center_ah(cx, cy, a, h)
    }

    /// Current velocity components `(dcx, dcy, daspect,
    /// dheight)` — useful for motion-informed matching heuristics
    /// beyond IoU.
    pub fn velocity(&self) -> (f32, f32, f32, f32) {
        (self.mean[4], self.mean[5], self.mean[6], self.mean[7])
    }

    /// Read the raw 8-state mean vector.  Round-trippable through
    /// [`Self::from_raw_state`] for state serialisation.
    pub fn mean_ref(&self) -> &[f32; 8] {
        &self.mean
    }

    /// Read the raw 8x8 covariance matrix.  Round-trippable
    /// through [`Self::from_raw_state`].
    pub fn cov_ref(&self) -> &[[f32; 8]; 8] {
        &self.cov
    }

    /// Reconstruct from previously-captured `(mean, cov)`.  Used
    /// by [`crate::snapshot::restore_bytetrack`] to hydrate a
    /// tracker session from opaque bytes.
    pub fn from_raw_state(mean: [f32; 8], cov: [[f32; 8]; 8]) -> Self {
        Self { mean, cov }
    }
}

/// Invert a 4x4 matrix.  Returns `None` if the determinant is
/// too small to be numerically safe.  Straight cofactor
/// expansion — 4x4 is small enough that a hand-rolled inverse
/// beats pulling `nalgebra`.
fn invert_4x4(m: &[[f32; 4]; 4]) -> Option<[[f32; 4]; 4]> {
    // Compute the adjugate (transposed cofactor matrix) and
    // divide by the determinant.  Standard formulation from any
    // linear-algebra reference.
    let mut inv = [[0.0f32; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            inv[i][j] = cofactor_4x4(m, j, i);
        }
    }
    let det: f32 = (0..4).map(|c| m[0][c] * inv[c][0]).sum();
    if det.abs() < 1e-12 {
        return None;
    }
    for i in 0..4 {
        for j in 0..4 {
            inv[i][j] /= det;
        }
    }
    Some(inv)
}

fn cofactor_4x4(m: &[[f32; 4]; 4], skip_row: usize, skip_col: usize) -> f32 {
    // Build the 3x3 minor by skipping the given row/col.
    let mut minor = [[0.0f32; 3]; 3];
    let mut mi = 0;
    for i in 0..4 {
        if i == skip_row {
            continue;
        }
        let mut mj = 0;
        for j in 0..4 {
            if j == skip_col {
                continue;
            }
            minor[mi][mj] = m[i][j];
            mj += 1;
        }
        mi += 1;
    }
    let sign = if (skip_row + skip_col) % 2 == 0 { 1.0 } else { -1.0 };
    sign * det_3x3(&minor)
}

fn det_3x3(m: &[[f32; 3]; 3]) -> f32 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_from_bbox_pins_position_state_from_measurement() {
        let b = BBox::xywh(10.0, 20.0, 30.0, 40.0); // center (25, 40), a=0.75, h=40
        let kf = KalmanFilter::new(&b);
        let (cx, cy, a, h) = kf.state();
        assert!((cx - 25.0).abs() < 1e-4);
        assert!((cy - 40.0).abs() < 1e-4);
        assert!((a - 0.75).abs() < 1e-4);
        assert!((h - 40.0).abs() < 1e-4);
        let (dcx, dcy, _, _) = kf.velocity();
        assert_eq!(dcx, 0.0);
        assert_eq!(dcy, 0.0);
    }

    #[test]
    fn predict_advances_position_by_velocity() {
        let b = BBox::xywh(0.0, 0.0, 10.0, 10.0);
        let mut kf = KalmanFilter::new(&b);
        // Manually seed a velocity of (2, 3) in the mean vector.
        kf.mean[4] = 2.0;
        kf.mean[5] = 3.0;
        kf.predict();
        let (cx, cy, _, _) = kf.state();
        // Started at center (5, 5); after predict with v=(2,3):
        // expect (7, 8).
        assert!((cx - 7.0).abs() < 1e-4);
        assert!((cy - 8.0).abs() < 1e-4);
    }

    #[test]
    fn update_drives_state_toward_measurement() {
        let b1 = BBox::xywh(0.0, 0.0, 10.0, 10.0); // center (5, 5)
        let mut kf = KalmanFilter::new(&b1);
        kf.predict();
        let b2 = BBox::xywh(10.0, 10.0, 10.0, 10.0); // center (15, 15)
        kf.update(&b2);
        let (cx, cy, _, _) = kf.state();
        // After one predict + update, the state should be between
        // the initial (5, 5) and the observation (15, 15).
        assert!(cx > 5.0 && cx <= 15.0, "cx = {cx}");
        assert!(cy > 5.0 && cy <= 15.0, "cy = {cy}");
    }

    #[test]
    fn repeated_updates_converge_to_measurement() {
        let b1 = BBox::xywh(0.0, 0.0, 10.0, 10.0);
        let mut kf = KalmanFilter::new(&b1);
        let target = BBox::xywh(20.0, 20.0, 10.0, 10.0);
        for _ in 0..20 {
            kf.predict();
            kf.update(&target);
        }
        let (cx, cy, _, _) = kf.state();
        // After many updates at a stationary target, the state
        // should converge to the target's center (25, 25).
        assert!((cx - 25.0).abs() < 0.5, "cx = {cx}");
        assert!((cy - 25.0).abs() < 0.5, "cy = {cy}");
    }

    #[test]
    fn bbox_round_trips_through_state() {
        let b = BBox::xywh(10.0, 20.0, 30.0, 40.0);
        let kf = KalmanFilter::new(&b);
        let projected = kf.bbox();
        assert!((projected.x - b.x).abs() < 1e-3);
        assert!((projected.y - b.y).abs() < 1e-3);
        assert!((projected.width - b.width).abs() < 1e-3);
        assert!((projected.height - b.height).abs() < 1e-3);
    }

    #[test]
    fn invert_4x4_identity_returns_identity() {
        let i = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let inv = invert_4x4(&i).unwrap();
        for r in 0..4 {
            for c in 0..4 {
                let expected = if r == c { 1.0 } else { 0.0 };
                assert!((inv[r][c] - expected).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn invert_4x4_singular_returns_none() {
        // Row 0 == Row 1 → singular.
        let m = [
            [1.0, 2.0, 3.0, 4.0],
            [1.0, 2.0, 3.0, 4.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        assert!(invert_4x4(&m).is_none());
    }

    #[test]
    fn invert_4x4_diagonal_scales_correctly() {
        let m = [
            [2.0, 0.0, 0.0, 0.0],
            [0.0, 4.0, 0.0, 0.0],
            [0.0, 0.0, 5.0, 0.0],
            [0.0, 0.0, 0.0, 10.0],
        ];
        let inv = invert_4x4(&m).unwrap();
        assert!((inv[0][0] - 0.5).abs() < 1e-6);
        assert!((inv[1][1] - 0.25).abs() < 1e-6);
        assert!((inv[2][2] - 0.2).abs() < 1e-6);
        assert!((inv[3][3] - 0.1).abs() < 1e-6);
    }
}
