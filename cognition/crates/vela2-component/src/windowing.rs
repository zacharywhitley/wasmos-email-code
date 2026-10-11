// Pure-logic helpers for Vela 2.0 input windowing + logit
// combining.  Lives OUTSIDE the `#[cfg(target_family = "wasm")]
// mod component` gate so these helpers build and run under native
// `cargo test`, where the component body (wit-bindgen-generated,
// wasm-only extern references) can not.

/// Partition `[0, num_state_toks)` into windows of at most
/// `max_window` tokens with `overlap` tokens shared between
/// consecutive windows.  Returns a list of half-open ranges
/// `[(start_0, end_0), (start_1, end_1), ...]` covering the
/// whole input, in order.
///
/// Edge cases:
/// * `num_state_toks == 0`  → `[(0, 0)]` (one empty window — the
///   caller still has to call the model to get option logits).
/// * `num_state_toks <= max_window` → one window `(0,
///   num_state_toks)`; overlap is irrelevant.
/// * `overlap >= max_window` → clamped to `max_window - 1` so the
///   window loop always advances by at least one token.
/// * `max_window == 0` → treated as 1 (a 0-width window would
///   loop forever).
pub fn compute_windows(
    num_state_toks: usize,
    max_window: usize,
    overlap: usize,
) -> Vec<(usize, usize)> {
    let max_window = max_window.max(1);
    if num_state_toks == 0 {
        return vec![(0, 0)];
    }
    if num_state_toks <= max_window {
        return vec![(0, num_state_toks)];
    }
    let overlap = overlap.min(max_window.saturating_sub(1));
    let step = max_window - overlap;
    let mut out = Vec::new();
    let mut start = 0usize;
    loop {
        let end = (start + max_window).min(num_state_toks);
        out.push((start, end));
        if end >= num_state_toks { break; }
        start += step;
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogitCombiner {
    Average,
    MaxPool,
}

/// Elementwise combine per-window logits into a single logit
/// vector.  All windows must produce the same number of logits
/// (one per label slot of a given question).  An empty input
/// returns an empty vector.
pub fn combine(windows: &[Vec<f32>], method: LogitCombiner) -> Vec<f32> {
    if windows.is_empty() { return Vec::new(); }
    let n = windows[0].len();
    if n == 0 { return Vec::new(); }
    let mut out = vec![0.0f32; n];
    match method {
        LogitCombiner::Average => {
            for w in windows {
                for (i, &v) in w.iter().enumerate().take(n) {
                    out[i] += v;
                }
            }
            let k = windows.len() as f32;
            for v in &mut out { *v /= k; }
        }
        LogitCombiner::MaxPool => {
            for v in &mut out { *v = f32::NEG_INFINITY; }
            for w in windows {
                for (i, &v) in w.iter().enumerate().take(n) {
                    if v > out[i] { out[i] = v; }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_window_when_fits() {
        assert_eq!(compute_windows(100, 8192, 512), vec![(0, 100)]);
        assert_eq!(compute_windows(8192, 8192, 512), vec![(0, 8192)]);
    }

    #[test]
    fn two_windows_when_one_over() {
        // 8193 tokens: window 1 = [0, 8192), window 2 = [8192-512, 8193).
        assert_eq!(
            compute_windows(8193, 8192, 512),
            vec![(0, 8192), (8192 - 512, 8193)],
        );
    }

    #[test]
    fn three_windows_tight_fit() {
        // 2 * max_window - overlap tokens exactly: still three
        // windows because the second window ends at 2 * max_window
        // - overlap, so we need a third to cover the remaining
        // tokens if any.
        //
        // Here: max = 4, overlap = 1, step = 3, n = 7:
        //   w0 = [0, 4), w1 = [3, 7).  Two windows.
        assert_eq!(
            compute_windows(7, 4, 1),
            vec![(0, 4), (3, 7)],
        );
        // n = 8, max = 4, overlap = 1, step = 3:
        //   w0 = [0, 4), w1 = [3, 7), w2 = [6, 8).
        assert_eq!(
            compute_windows(8, 4, 1),
            vec![(0, 4), (3, 7), (6, 8)],
        );
    }

    #[test]
    fn empty_input_single_empty_window() {
        assert_eq!(compute_windows(0, 8192, 512), vec![(0, 0)]);
    }

    #[test]
    fn overlap_clamped_below_max_window() {
        // overlap >= max_window would make the loop stall; clamp
        // to max_window - 1 so step >= 1.
        let ws = compute_windows(10, 4, 10);
        // Every window must advance.
        for i in 1..ws.len() {
            assert!(ws[i].0 > ws[i - 1].0, "windows must advance: {ws:?}");
        }
        assert_eq!(ws.last().unwrap().1, 10);
    }

    #[test]
    fn zero_max_window_treated_as_one() {
        // Pathological but shouldn't panic.
        let ws = compute_windows(3, 0, 0);
        assert_eq!(ws, vec![(0, 1), (1, 2), (2, 3)]);
    }

    #[test]
    fn combine_average_two_windows() {
        let a = vec![1.0, 2.0, 3.0];
        let b = vec![3.0, 4.0, 5.0];
        let got = combine(&[a, b], LogitCombiner::Average);
        assert_eq!(got, vec![2.0, 3.0, 4.0]);
    }

    #[test]
    fn combine_maxpool_two_windows() {
        let a = vec![1.0, 5.0, 3.0];
        let b = vec![4.0, 2.0, 6.0];
        let got = combine(&[a, b], LogitCombiner::MaxPool);
        assert_eq!(got, vec![4.0, 5.0, 6.0]);
    }

    #[test]
    fn combine_single_window_is_identity() {
        let v = vec![1.5, -0.3, 42.0];
        assert_eq!(combine(&[v.clone()], LogitCombiner::Average), v);
        assert_eq!(combine(&[v.clone()], LogitCombiner::MaxPool), v);
    }

    #[test]
    fn combine_empty_input() {
        let empty: Vec<Vec<f32>> = Vec::new();
        assert!(combine(&empty, LogitCombiner::Average).is_empty());
        assert!(combine(&empty, LogitCombiner::MaxPool).is_empty());
    }

    #[test]
    fn windows_cover_entire_input() {
        // Random-ish parameter sweep.
        for n in [1usize, 50, 1000, 8192, 10_000, 20_000] {
            for max in [1usize, 4, 64, 8192] {
                for overlap in [0usize, 1, 128, 512] {
                    let ws = compute_windows(n, max, overlap);
                    assert!(!ws.is_empty(), "n={n} max={max} overlap={overlap}");
                    assert_eq!(ws[0].0, 0, "first window must start at 0");
                    assert_eq!(ws.last().unwrap().1, n, "last window must end at n");
                    for &(s, e) in &ws {
                        assert!(s < e || (s == 0 && e == 0),
                            "window ({s},{e}) must be non-empty unless n=0");
                        assert!(e - s <= max.max(1),
                            "window too wide: ({s},{e}) > max={max}");
                    }
                    for i in 1..ws.len() {
                        assert!(ws[i].0 > ws[i - 1].0, "must advance");
                        // Must overlap or touch: zero overlap means
                        // consecutive windows meet at a point.
                        assert!(ws[i].0 <= ws[i - 1].1,
                            "windows must not leave a gap: {:?}", &ws[i - 1..=i]);
                    }
                }
            }
        }
    }
}
