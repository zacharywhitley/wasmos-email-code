//! Pool a `[seq, dim]` slab of BERT hidden states into a `[dim]`
//! sentence embedding, then L2-normalise, then optionally matryoshka-
//! truncate.
//!
//! Nomic-embed-text-v1.5 uses **mean-pool with attention mask** (its
//! `1_Pooling/config.json` sets `pooling_mode_mean_tokens: true` — NOT
//! `pooling_mode_cls_token`, unlike the BGE family the original M11
//! pipeline targeted). `mean_pool_normalise` is the load-bearing
//! function this component calls; `cls_pool_normalise` stays here
//! (with tests) so a future CLS-pool embed model doesn't have to
//! re-derive it.
//!
//! Matryoshka truncation is a nomic-family feature: the model was
//! trained so the first `n ∈ {64, 128, 256, 512, 768}` dimensions
//! retain retrieval quality. `matryoshka_truncate` takes the first
//! `n`, then re-normalises (the truncated vector is not unit-length
//! any more, so we restore the WIT contract's "output is
//! L2-normalised" guarantee).

/// Nomic's matryoshka-trained dimensions. Callers passing anything
/// else get rejected at the WIT boundary — the trained dimensions are
/// the only ones with a quality guarantee.
pub const MATRYOSHKA_DIMS: &[u32] = &[64, 128, 256, 512, 768];

/// Mean-pool with attention mask, then L2-normalise. Averages every
/// token whose attention_mask entry is non-zero — the standard
/// `sentence-transformers` mean-pooling recipe. This is the recipe
/// nomic uses.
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

/// CLS-token pool: take the first token's row from a `[seq, dim]`
/// flattened slab, L2-normalise it. Not used by nomic (which uses
/// mean-pool) but preserved so a future BGE-/CLS-pool workload can
/// call it without re-deriving.
pub fn cls_pool_normalise(
    hidden: &[f32],
    seq: usize,
    dim: usize,
) -> Result<Vec<f32>, String> {
    if hidden.len() != seq * dim {
        return Err(format!(
            "cls_pool: expected {seq}*{dim} = {} f32s, got {}",
            seq * dim,
            hidden.len()
        ));
    }
    if seq == 0 {
        return Err("cls_pool: seq is zero".into());
    }
    let mut out = hidden[..dim].to_vec();
    l2_normalise(&mut out);
    Ok(out)
}

/// Matryoshka truncation: take the first `target` dimensions of an
/// already-L2-normalised `v`, then re-normalise. `target` must be one
/// of the trained matryoshka dimensions or the caller gets an error
/// (checked upstream too, but defensive).
pub fn matryoshka_truncate(v: &[f32], target: u32) -> Result<Vec<f32>, String> {
    if !MATRYOSHKA_DIMS.contains(&target) {
        return Err(format!(
            "matryoshka: target-dim {target} is not one of the trained \
             dimensions {:?}",
            MATRYOSHKA_DIMS
        ));
    }
    let target = target as usize;
    if v.len() < target {
        return Err(format!(
            "matryoshka: cannot truncate {}-dim vector to {target} dims",
            v.len()
        ));
    }
    let mut out = v[..target].to_vec();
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

    #[test]
    fn cls_pool_returns_normalised_first_row() {
        // seq=2, dim=3. First row [3.0, 4.0, 0.0] → norm 5 → [0.6,0.8,0.0].
        let hidden = vec![3.0, 4.0, 0.0, 100.0, 200.0, 300.0];
        let out = cls_pool_normalise(&hidden, 2, 3).unwrap();
        assert!((out[0] - 0.6).abs() < 1e-6);
        assert!((out[1] - 0.8).abs() < 1e-6);
        assert!((out[2] - 0.0).abs() < 1e-6);
    }

    #[test]
    fn cls_pool_rejects_wrong_shape() {
        let hidden = vec![1.0f32, 2.0, 3.0];
        assert!(cls_pool_normalise(&hidden, 2, 3).is_err());
        assert!(cls_pool_normalise(&hidden, 0, 3).is_err());
    }

    #[test]
    fn cls_pool_zero_vector_stays_zero_via_eps() {
        let hidden = vec![0.0f32; 4];
        let out = cls_pool_normalise(&hidden, 1, 4).unwrap();
        for x in &out {
            assert!(x.abs() < 1e-6);
        }
    }

    #[test]
    fn matryoshka_truncate_128_reduces_dim() {
        let v: Vec<f32> = (0..768).map(|i| (i as f32) / 768.0).collect();
        // The input vector isn't unit-norm; matryoshka_truncate takes
        // the first n and normalises. Correctness of "first n" is what
        // matters here.
        let out = matryoshka_truncate(&v, 128).unwrap();
        assert_eq!(out.len(), 128);
        let norm: f32 = out.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-4);
        // The relative ordering of the first n components is preserved.
        for i in 1..128 {
            assert!(out[i] >= out[i - 1] - 1e-6);
        }
    }

    #[test]
    fn matryoshka_truncate_rejects_untrained_dim() {
        let v = vec![0.5f32; 768];
        assert!(matryoshka_truncate(&v, 100).is_err());
        assert!(matryoshka_truncate(&v, 0).is_err());
    }

    #[test]
    fn matryoshka_truncate_768_is_identity_ish() {
        // Passing target = full dim is the "no-op" case; input already
        // normalised, output should equal input up to fp noise.
        let mut v = vec![0.5f32; 768];
        let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        for x in v.iter_mut() {
            *x /= norm;
        }
        let out = matryoshka_truncate(&v, 768).unwrap();
        assert_eq!(out.len(), 768);
        for i in 0..768 {
            assert!((out[i] - v[i]).abs() < 1e-6);
        }
    }
}
