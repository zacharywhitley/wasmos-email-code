//! [`Oracle`] trait + two ready-made implementations.

/// The oracle — decides whether an actual output matches the
/// expected output.
///
/// Callers with a domain-specific comparison (e.g. IoU-based
/// BoundingBox equality, sequence-invariant list comparison)
/// implement this trait for their [`Output`] type.
pub trait Oracle<Output> {
    /// `true` iff `actual` is acceptable given `expected` and
    /// the per-case tolerance override.  Return `false`
    /// (matches don't pass) plus optionally a diagnostic
    /// message via [`describe_mismatch`] which callers query
    /// on a `false` result.
    ///
    /// [`describe_mismatch`]: Self::describe_mismatch
    fn matches(&self, expected: &Output, actual: &Output, tolerance: Option<f32>) -> bool;

    /// Human-readable explanation of why `actual` didn't match
    /// `expected`.  Called only when [`matches`] returned
    /// `false`; a default implementation returns a generic
    /// message so callers don't have to implement it if their
    /// oracle doesn't have richer diagnostics.
    ///
    /// [`matches`]: Self::matches
    fn describe_mismatch(&self, _expected: &Output, _actual: &Output) -> String {
        "actual output did not match expected".to_string()
    }
}

/// Exact-match oracle — structural equality via
/// [`PartialEq`].  Ignores per-case tolerance.
pub struct ExactMatch;

impl<Output: PartialEq> Oracle<Output> for ExactMatch {
    fn matches(&self, expected: &Output, actual: &Output, _tolerance: Option<f32>) -> bool {
        expected == actual
    }

    fn describe_mismatch(&self, _expected: &Output, _actual: &Output) -> String {
        "structural equality failed".to_string()
    }
}

/// Float-tolerance oracle — accepts up to a caller-supplied
/// epsilon per element.  Suite-level default epsilon set at
/// construction; per-case tolerance overrides it.
pub struct FloatTolerance {
    /// Default epsilon used when a case doesn't override.
    pub default_epsilon: f32,
}

impl FloatTolerance {
    /// Construct with a default epsilon.
    pub fn new(default_epsilon: f32) -> Self {
        Self { default_epsilon }
    }
}

impl Oracle<f32> for FloatTolerance {
    fn matches(&self, expected: &f32, actual: &f32, tolerance: Option<f32>) -> bool {
        let eps = tolerance.unwrap_or(self.default_epsilon);
        (expected - actual).abs() <= eps
    }

    fn describe_mismatch(&self, expected: &f32, actual: &f32) -> String {
        format!(
            "float mismatch: expected={expected}, actual={actual}, |Δ|={}",
            (expected - actual).abs(),
        )
    }
}

impl Oracle<Vec<f32>> for FloatTolerance {
    fn matches(&self, expected: &Vec<f32>, actual: &Vec<f32>, tolerance: Option<f32>) -> bool {
        if expected.len() != actual.len() {
            return false;
        }
        let eps = tolerance.unwrap_or(self.default_epsilon);
        expected
            .iter()
            .zip(actual.iter())
            .all(|(e, a)| (e - a).abs() <= eps)
    }

    fn describe_mismatch(&self, expected: &Vec<f32>, actual: &Vec<f32>) -> String {
        if expected.len() != actual.len() {
            return format!(
                "vector length mismatch: expected={} actual={}",
                expected.len(),
                actual.len(),
            );
        }
        let max_delta = expected
            .iter()
            .zip(actual.iter())
            .map(|(e, a)| (e - a).abs())
            .fold(0.0f32, f32::max);
        format!("vector mismatch: max |Δ|={max_delta}")
    }
}
