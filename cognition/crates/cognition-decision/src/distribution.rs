//! [`Distribution`] — the output shape of every decision
//! model, and its numerical invariants (§11).
//!
//! A distribution is a list of `(candidate-id, probability)`
//! entries.  The list-of-tuples shape (rather than
//! `HashMap<String, f64>`) is deliberate:
//!
//! - Preserves the caller's candidate ordering, which
//!   [`crate::projections::score`] needs to compute the
//!   expected value.
//! - Round-trips through the WIT boundary
//!   (`list<tuple<string, float64>>`) without a wrap type.
//! - Deterministic iteration for reproducible tests.

use crate::DecisionError;

/// A probability, in `[0, 1]`.  Type alias only — kept for
/// readability at call sites where a bare `f64` would leave
/// the reader guessing the units.
pub type Probability = f64;

/// Tolerance for the `Σp ≈ 1` invariant.  A backend whose
/// mass sums to `1 ± SUM_EPSILON` is accepted; further off
/// than that is treated as a broken backend and rejected
/// with [`DecisionError::InvalidDistribution`] rather than
/// silently renormalized (§21).
///
/// `1e-6` gives roughly six digits of headroom, which
/// covers f32 softmax round-trip without swallowing real
/// bugs (e.g. an entry accidentally dropped from the list).
pub const SUM_EPSILON: f64 = 1e-6;

/// Discrete probability distribution over a caller-declared
/// candidate set.
///
/// # Invariants
///
/// Guaranteed by [`Distribution::new`]:
///
/// 1. Every `p` is finite and in `[0, 1]`.
/// 2. `|Σp - 1| ≤ SUM_EPSILON`.
/// 3. The candidate order matches the caller-declared order
///    when the constructor is fed via
///    [`Distribution::from_candidates`].
///
/// Duplicate ids are rejected — the caller sees exactly one
/// entry per candidate.
#[derive(Debug, Clone, PartialEq)]
pub struct Distribution {
    entries: Vec<(String, Probability)>,
}

impl Distribution {
    /// Build a distribution from a list of `(id, p)` pairs,
    /// validating every invariant (§11).  Returns
    /// [`DecisionError::InvalidDistribution`] on violation
    /// rather than renormalizing.
    pub fn new(
        entries: impl IntoIterator<Item = (String, Probability)>,
    ) -> Result<Self, DecisionError> {
        let entries: Vec<_> = entries.into_iter().collect();
        if entries.is_empty() {
            return Err(DecisionError::InvalidDistribution(
                "distribution is empty".into(),
            ));
        }

        let mut sum = 0.0f64;
        let mut seen: Vec<&str> = Vec::with_capacity(entries.len());
        for (id, p) in &entries {
            if !p.is_finite() {
                return Err(DecisionError::InvalidDistribution(format!(
                    "non-finite probability at {id:?}: {p}"
                )));
            }
            if *p < 0.0 || *p > 1.0 {
                return Err(DecisionError::InvalidDistribution(format!(
                    "probability out of [0,1] at {id:?}: {p}"
                )));
            }
            if seen.iter().any(|prev| *prev == id.as_str()) {
                return Err(DecisionError::InvalidDistribution(format!(
                    "duplicate candidate id: {id:?}"
                )));
            }
            seen.push(id.as_str());
            sum += *p;
        }
        if (sum - 1.0).abs() > SUM_EPSILON {
            return Err(DecisionError::InvalidDistribution(format!(
                "mass sums to {sum} (expected 1.0 ± {SUM_EPSILON})"
            )));
        }

        Ok(Self { entries })
    }

    /// Build a distribution and verify every id matches a
    /// caller-declared candidate.  This is the boundary at
    /// which §11 invariant 3 (winner ∈ candidate set) is
    /// enforced — projections rely on it, so a broken
    /// backend cannot slip through by returning ids it
    /// wasn't asked about.
    pub fn from_candidates(
        entries: impl IntoIterator<Item = (String, Probability)>,
        candidate_ids: &[String],
    ) -> Result<Self, DecisionError> {
        let dist = Self::new(entries)?;
        for (id, _) in &dist.entries {
            if !candidate_ids.iter().any(|c| c == id) {
                return Err(DecisionError::InvalidDistribution(format!(
                    "distribution mentions id {id:?} not in candidate set"
                )));
            }
        }
        if dist.entries.len() != candidate_ids.len() {
            return Err(DecisionError::InvalidDistribution(format!(
                "distribution has {} entries; candidate set has {}",
                dist.entries.len(),
                candidate_ids.len(),
            )));
        }
        Ok(dist)
    }

    /// Iterate `(id, p)` entries in the order the backend
    /// returned them (which, when the backend behaves,
    /// matches the caller-declared candidate order).
    pub fn iter(&self) -> impl Iterator<Item = (&str, Probability)> {
        self.entries.iter().map(|(id, p)| (id.as_str(), *p))
    }

    /// Number of entries.  Always equals `candidates.len()`
    /// when constructed via [`Self::from_candidates`].
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` if the distribution has no entries.  Cannot
    /// happen when constructed via [`Self::new`], since that
    /// rejects empty input — kept as a public predicate so
    /// callers don't need to compare against zero.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Lookup by id.  Returns `None` for ids the backend
    /// didn't include — normal for streaming or partial
    /// results in future strategies.
    pub fn get(&self, id: &str) -> Option<Probability> {
        self.entries
            .iter()
            .find_map(|(k, p)| (k == id).then_some(*p))
    }

    /// Highest-probability entry.  Ties broken by first
    /// occurrence, which matches the caller-declared
    /// candidate order under [`Self::from_candidates`].
    pub fn argmax(&self) -> (&str, Probability) {
        // new() rejects empty input, so at least one entry.
        let (id, p) = self
            .entries
            .iter()
            .max_by(|a, b| {
                a.1.partial_cmp(&b.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .expect("Distribution::new rejects empty");
        (id.as_str(), *p)
    }

    /// Shannon entropy of the distribution, in nats.  Used
    /// by [`crate::calibration::ConfidenceMethod::Entropy`].
    /// Returns `0.0` for a deterministic one-hot
    /// distribution.
    pub fn entropy_nats(&self) -> f64 {
        self.entries
            .iter()
            .map(|(_, p)| if *p > 0.0 { -p * p.ln() } else { 0.0 })
            .sum()
    }

    /// Margin between the top-1 and top-2 probabilities.
    /// Used by
    /// [`crate::calibration::ConfidenceMethod::Margin`].
    /// Returns the top-1 probability itself when there is
    /// only one candidate (no runner-up to subtract).
    pub fn margin(&self) -> f64 {
        let mut ps: Vec<f64> = self.entries.iter().map(|(_, p)| *p).collect();
        ps.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
        match ps.as_slice() {
            [only] => *only,
            [first, second, ..] => first - second,
            [] => 0.0,
        }
    }
}

impl<'a> IntoIterator for &'a Distribution {
    type Item = (&'a str, Probability);
    type IntoIter = Box<dyn Iterator<Item = Self::Item> + 'a>;
    fn into_iter(self) -> Self::IntoIter {
        Box::new(self.iter())
    }
}
