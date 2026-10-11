// Latent construction between the encoder and decoder graphs. Ported from
// inflect.worker.js:153-160 / inference-nodejs/run.js:162-169:
//
//   z_p[i] = m[i] + noise[i] * exp(logs[i]) * variation
//
// The three inputs come from the encoder (m and logs are its
// m_p_expanded/logs_p_expanded outputs) and from the seeded RNG (noise).
// See docs/milestone-2-decomposition.md §1 for why this stage stays in the
// semantic component instead of moving behind the inference seam.

/// Constructs `z_p` for the decoder. `m`, `logs`, and `noise` must all be
/// the same length (inter_channels × frame_count) and are consumed
/// element-wise.
pub fn build_zp(m: &[f32], logs: &[f32], noise: &[f32], variation: f32) -> Vec<f32> {
    assert_eq!(m.len(), logs.len(), "m and logs length mismatch");
    assert_eq!(m.len(), noise.len(), "m and noise length mismatch");
    m.iter()
        .zip(logs.iter())
        .zip(noise.iter())
        .map(|((&m_i, &logs_i), &noise_i)| m_i + noise_i * logs_i.exp() * variation)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_scalar_formula() {
        // Small hand-computable case: variation = 1.0, logs = 0 (exp = 1),
        // so z_p == m + noise.
        let m = [1.0, 2.0, 3.0];
        let logs = [0.0, 0.0, 0.0];
        let noise = [0.5, -0.5, 0.25];
        let zp = build_zp(&m, &logs, &noise, 1.0);
        assert_eq!(zp, vec![1.5, 1.5, 3.25]);
    }

    #[test]
    fn variation_scales_the_noise_contribution() {
        let m = [0.0];
        let logs = [0.0];
        let noise = [1.0];
        assert_eq!(build_zp(&m, &logs, &noise, 0.0), vec![0.0]);
        assert_eq!(build_zp(&m, &logs, &noise, 0.667), vec![0.667]);
    }

    #[test]
    fn exp_of_logs_scales_before_variation() {
        // logs = ln(4), noise = 1, variation = 0.5 → z_p = m + 4 * 0.5 = m + 2
        let logs_val = (4.0f32).ln();
        let m = [10.0];
        let noise = [1.0];
        let zp = build_zp(&m, &[logs_val], &noise, 0.5);
        // Not bit-exact — one exp() + one mul introduces rounding.
        assert!((zp[0] - 12.0).abs() < 1e-6, "got {}", zp[0]);
    }
}
