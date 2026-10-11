//! Pool a `[seq, dim]` slab of BERT hidden states into a `[dim]`
//! sentence embedding, then L2-normalise.
//!
//! Intfloat/e5-small-v2 uses **mean-pool with attention mask** — its
//! `1_Pooling/config.json` sets `pooling_mode_mean_tokens: true`. Same
//! recipe nomic-embed-text-v1.5 uses (see
//! crates/embed-component/src/pool.rs); this file is a byte-for-byte
//! copy of the M11 `mean_pool_normalise` + private `l2_normalise`
//! helper. Kept as a local copy (not a cross-crate dep on
//! embed-component) so the two crates stay independently buildable
//! and there's no risk of embed-component's `#[link_section =
//! "wasmos-provider-manifest"]` custom section bleeding into the
//! embed-e5 component.
//!
//! No matryoshka truncation: e5-small-v2 was not trained as a
//! matryoshka representation. The WIT `target-dim: Some(n)` knob is
//! rejected at the boundary for anything other than `Some(384)` (a
//! no-op) — see the caller in `lib.rs`.

/// Mean-pool with attention mask, then L2-normalise. Averages every
/// token whose attention_mask entry is non-zero — the standard
/// `sentence-transformers` mean-pooling recipe. This is the recipe
/// e5 uses.
pub fn mean_pool_normalise(
    hidden: &[f32],
    attention_mask: &[u32],
    seq: usize,
    dim: usize,
) -> Result<Vec<f32>, String> {
    if hidden.len() != seq * dim {
        return Err(format!(
            "mean_pool: expected {seq}*{dim} = {} f32s, got {}",
            seq * dim,
            hidden.len()
        ));
    }
    if attention_mask.len() != seq {
        return Err(format!(
            "mean_pool: attention_mask has {} entries; expected {seq}",
            attention_mask.len()
        ));
    }
    let mut out = vec![0f32; dim];
    let mut mask_sum: f32 = 0.0;
    for t in 0..seq {
        let m = attention_mask[t] as f32;
        if m == 0.0 {
            continue;
        }
        mask_sum += m;
        let row = &hidden[t * dim..(t + 1) * dim];
        for d in 0..dim {
            out[d] += row[d] * m;
        }
    }
    if mask_sum <= 0.0 {
        return Err("mean_pool: attention_mask is all zero".into());
    }
    for x in out.iter_mut() {
        *x /= mask_sum;
    }
    l2_normalise(&mut out);
    Ok(out)
}

/// In-place L2 normalisation with the standard eps guard sentence-
/// transformers uses (`clip_norm=1e-12`) so a genuinely zero vector
/// doesn't produce NaN.
fn l2_normalise(v: &mut [f32]) {
    let mut sq: f32 = 0.0;
    for &x in v.iter() {
        sq += x * x;
    }
    let norm = sq.sqrt().max(1e-12);
    for x in v.iter_mut() {
        *x /= norm;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mean_pool_averages_only_masked_tokens() {
        // seq=3, dim=2. Rows [1,0],[3,0],[7,0]; mask [1,1,0]. Mean over
        // rows 0-1 is [2, 0]. L2-normalised → [1, 0].
        let hidden = vec![1.0, 0.0, 3.0, 0.0, 7.0, 0.0];
        let mask = vec![1u32, 1, 0];
        let out = mean_pool_normalise(&hidden, &mask, 3, 2).unwrap();
        assert!((out[0] - 1.0).abs() < 1e-6);
        assert!((out[1] - 0.0).abs() < 1e-6);
    }

    #[test]
    fn mean_pool_rejects_all_zero_mask() {
        let hidden = vec![1.0f32, 2.0];
        let mask = vec![0u32];
        assert!(mean_pool_normalise(&hidden, &mask, 1, 2).is_err());
    }

    #[test]
    fn mean_pool_rejects_wrong_shape() {
        let hidden = vec![1.0f32, 2.0, 3.0];
        let mask = vec![1u32, 1];
        assert!(mean_pool_normalise(&hidden, &mask, 2, 3).is_err());
    }
}
