//! Kuhn-Munkres (Hungarian) rectangular-cost assignment.
//!
//! Given an `n x m` cost matrix, returns the assignment that
//! minimizes the sum of assigned costs.  Handles rectangular
//! matrices by padding to a square with a large sentinel cost.
//!
//! Fine up to ~100 rows/cols; adequate for MOT-family trackers.
//! Larger n calls for a specialized sparse assigner (SPFA cost
//! scaling, Jonker-Volgenant), out of scope here.

/// Solve the assignment problem for a rectangular cost matrix.
///
/// Returns a `Vec<(row, col)>` giving the optimal pairing —
/// `min(n_rows, n_cols)` pairs when the matrix is
/// well-formed.  A returned `col >= n_cols` indicates an
/// unassigned row (pathological — should not happen for square
/// inputs).
///
/// **Cost convention**: lower is better.  For a
/// similarity-shaped input (like IoU where higher is better),
/// the caller subtracts from a large constant (or uses
/// `1.0 - similarity`) before passing.
///
/// Returns an empty vec on empty input.
pub fn hungarian(cost: &[Vec<f32>]) -> Vec<(usize, usize)> {
    let n_rows = cost.len();
    if n_rows == 0 {
        return Vec::new();
    }
    let n_cols = cost[0].len();
    if n_cols == 0 {
        return Vec::new();
    }
    let n = n_rows.max(n_cols);
    // Pad to square with a sentinel value larger than any real
    // cost.  Compute max cost + 1 to guarantee the padding never
    // wins an assignment against a real entry.
    let mut sentinel = 1.0f32;
    for row in cost.iter() {
        for &v in row {
            if v.is_finite() && v > sentinel {
                sentinel = v;
            }
        }
    }
    sentinel += 1.0;
    let mut padded = vec![vec![sentinel; n]; n];
    for (i, row) in cost.iter().enumerate() {
        for (j, &v) in row.iter().enumerate() {
            padded[i][j] = if v.is_finite() { v } else { sentinel };
        }
    }
    let assignment = solve_square(&padded);
    // Trim assignments that map a real row to a padded column, or
    // that reference padded rows.
    assignment
        .into_iter()
        .enumerate()
        .filter_map(|(r, c)| {
            if r < n_rows && c < n_cols {
                Some((r, c))
            } else {
                None
            }
        })
        .collect()
}

/// Solve for a square cost matrix.  Returns a vec of length
/// `n` where `result[row] = col`.
///
/// Implements the O(n^3) Kuhn-Munkres via potentials + augmenting
/// paths.  Reference: Wikipedia "Hungarian algorithm" section on
/// the O(n^3) dense implementation.
fn solve_square(cost: &[Vec<f32>]) -> Vec<usize> {
    let n = cost.len();
    // u[i], v[j]: potentials.  0-indexed 1..=n arrays keep
    // 1-based indices matching the classic reference; simpler
    // to just use 0-indexed here.
    let mut u = vec![0.0f32; n + 1];
    let mut v = vec![0.0f32; n + 1];
    // p[j] = row assigned to column j (0 = unassigned).
    let mut p = vec![0usize; n + 1];
    // way[j] = previous column in the augmenting path.
    let mut way = vec![0usize; n + 1];

    for i in 1..=n {
        p[0] = i;
        let mut j0 = 0usize;
        let mut min_v = vec![f32::INFINITY; n + 1];
        let mut used = vec![false; n + 1];
        loop {
            used[j0] = true;
            let i0 = p[j0];
            let mut delta = f32::INFINITY;
            let mut j1 = 0usize;
            for j in 1..=n {
                if !used[j] {
                    let cur = cost[i0 - 1][j - 1] - u[i0] - v[j];
                    if cur < min_v[j] {
                        min_v[j] = cur;
                        way[j] = j0;
                    }
                    if min_v[j] < delta {
                        delta = min_v[j];
                        j1 = j;
                    }
                }
            }
            for j in 0..=n {
                if used[j] {
                    u[p[j]] += delta;
                    v[j] -= delta;
                } else {
                    min_v[j] -= delta;
                }
            }
            j0 = j1;
            if p[j0] == 0 {
                break;
            }
        }
        // Trace back the augmenting path.
        while j0 != 0 {
            let j1 = way[j0];
            p[j0] = p[j1];
            j0 = j1;
        }
    }

    // Build the result: for each row i, find the j with p[j] = i.
    let mut result = vec![n; n]; // n = "unassigned" sentinel
    for j in 1..=n {
        if p[j] != 0 {
            result[p[j] - 1] = j - 1;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_cost_returns_empty() {
        assert!(hungarian(&[]).is_empty());
        let empty: Vec<Vec<f32>> = vec![vec![]];
        assert!(hungarian(&empty).is_empty());
    }

    #[test]
    fn identity_costs_yield_diagonal_assignment() {
        // The cheapest per-row + per-col assignment is the
        // diagonal.
        let cost = vec![
            vec![0.0, 1.0, 1.0],
            vec![1.0, 0.0, 1.0],
            vec![1.0, 1.0, 0.0],
        ];
        let mut pairs = hungarian(&cost);
        pairs.sort();
        assert_eq!(pairs, vec![(0, 0), (1, 1), (2, 2)]);
    }

    #[test]
    fn reversed_costs_yield_anti_diagonal_assignment() {
        let cost = vec![
            vec![1.0, 1.0, 0.0],
            vec![1.0, 0.0, 1.0],
            vec![0.0, 1.0, 1.0],
        ];
        let mut pairs = hungarian(&cost);
        pairs.sort();
        assert_eq!(pairs, vec![(0, 2), (1, 1), (2, 0)]);
    }

    #[test]
    fn rectangular_more_rows_than_cols_drops_extra_rows() {
        let cost = vec![
            vec![0.0, 5.0],
            vec![5.0, 0.0],
            vec![10.0, 10.0], // extra row — will pair with padded col
        ];
        let pairs = hungarian(&cost);
        // Only 2 real cols → at most 2 real pairs.
        assert_eq!(pairs.len(), 2);
        let mut sorted = pairs;
        sorted.sort();
        // Rows 0 and 1 should be matched to cols 0 and 1
        // respectively (their costs are cheaper).
        assert_eq!(sorted, vec![(0, 0), (1, 1)]);
    }

    #[test]
    fn rectangular_more_cols_than_rows_drops_extra_cols() {
        let cost = vec![
            vec![0.0, 5.0, 10.0],
            vec![5.0, 0.0, 10.0],
        ];
        let pairs = hungarian(&cost);
        assert_eq!(pairs.len(), 2);
        let mut sorted = pairs;
        sorted.sort();
        assert_eq!(sorted, vec![(0, 0), (1, 1)]);
    }

    #[test]
    fn assignment_minimizes_total_cost() {
        // Every row can go to any col; verify the total is
        // minimum.
        let cost = vec![
            vec![7.0, 8.0, 6.0],
            vec![4.0, 2.0, 5.0],
            vec![3.0, 1.0, 9.0],
        ];
        let pairs = hungarian(&cost);
        let total: f32 = pairs.iter().map(|(r, c)| cost[*r][*c]).sum();
        // The optimum for this matrix is 7 + 2 + 3 = 12 wait
        // let me compute:
        //   row 0 → col 0 (7): row 1 → 1 (2), row 2 → 2 (9) = 18
        //   row 0 → col 0 (7): row 1 → 2 (5), row 2 → 1 (1) = 13
        //   row 0 → col 2 (6): row 1 → 1 (2), row 2 → 0 (3) = 11
        //   row 0 → col 2 (6): row 1 → 0 (4), row 2 → 1 (1) = 11
        //   row 0 → col 1 (8): row 1 → 2 (5), row 2 → 0 (3) = 16
        //   row 0 → col 1 (8): row 1 → 0 (4), row 2 → 2 (9) = 21
        // Minimum = 11.
        assert!((total - 11.0).abs() < 1e-4, "total = {total}");
    }

    #[test]
    fn iou_style_matching_after_negation() {
        // Trackers use IoU (higher better) → negate to a cost.
        // Track 0 overlaps detection 1 with IoU 0.9;
        // Track 1 overlaps detection 0 with IoU 0.8.
        // Expected assignment: (0, 1) + (1, 0).
        let iou = vec![vec![0.1, 0.9], vec![0.8, 0.2]];
        let cost: Vec<Vec<f32>> = iou
            .iter()
            .map(|row| row.iter().map(|v| 1.0 - v).collect())
            .collect();
        let mut pairs = hungarian(&cost);
        pairs.sort();
        assert_eq!(pairs, vec![(0, 1), (1, 0)]);
    }

    #[test]
    fn nan_costs_replaced_with_sentinel_pushed_last() {
        let cost = vec![
            vec![0.0, f32::NAN, 10.0],
            vec![10.0, 0.0, 10.0],
            vec![10.0, 10.0, 0.0],
        ];
        let mut pairs = hungarian(&cost);
        pairs.sort();
        assert_eq!(pairs, vec![(0, 0), (1, 1), (2, 2)]);
    }

    #[test]
    fn single_row_single_col_assigns_once() {
        let cost = vec![vec![42.0]];
        let pairs = hungarian(&cost);
        assert_eq!(pairs, vec![(0, 0)]);
    }
}
