//! Conformance suite for `cognition:vision/classify` decoder.
//!
//! The classifier operation itself (image → logits) requires
//! a real model; that's not testable here.  What IS testable
//! is the DECODER — given a raw logits vector + top-k limit +
//! label map, produce a ClassificationList with the invariants:
//!
//! 1. At most `k` entries.
//! 2. Entries ordered descending by score.
//! 3. Every entry's class_id + label round-trips from the
//!    input label map.
//! 4. No entries with score below a caller-supplied threshold.
//!
//! Any implementation of the decoder that passes this suite is
//! substitutable per §64.

use cognition_pipeline_conformance::{ConformanceCase, Suite};
use cognition_vision::{Classification, ClassificationList};

/// One classify-decode input.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassifyDecodeInput {
    /// Raw logits from a classifier's final layer.
    pub logits: Vec<f32>,
    /// Human-readable labels, indexed by class id.  Length
    /// must equal `logits.len()`.
    pub labels: Vec<String>,
    /// Maximum entries the decoder emits.
    pub k: u32,
    /// Minimum score required to include an entry.  `0.0`
    /// disables the threshold check.
    pub score_threshold: f32,
}

impl ClassifyDecodeInput {
    /// Convenience constructor.
    pub fn new(
        logits: Vec<f32>,
        labels: Vec<&str>,
        k: u32,
        score_threshold: f32,
    ) -> Self {
        Self {
            logits,
            labels: labels.into_iter().map(String::from).collect(),
            k,
            score_threshold,
        }
    }
}

fn cls(id: u32, label: &str, score: f32) -> Classification {
    Classification {
        class_id: id,
        label: label.into(),
        score,
    }
}

/// Build the classify-decode conformance suite.
///
/// Cases:
///
/// 1. **empty-logits-empty-list** — Empty logits → empty
///    ClassificationList.
/// 2. **single-class-top-1** — 1 logit → 1 entry with that
///    class id + label + score.
/// 3. **descending-score-order** — 3 logits [0.1, 0.9, 0.5],
///    k=3 → sorted [0.9, 0.5, 0.1].
/// 4. **top-k-truncation** — 5 logits, k=2 → first 2 by score.
/// 5. **threshold-filter** — 3 logits [0.9, 0.4, 0.05],
///    threshold 0.3 → 2 entries (0.9 + 0.4).
/// 6. **label-round-trip** — labels come back verbatim on
///    each returned entry.
/// 7. **k-larger-than-logits-length** — 3 logits, k=10 → 3
///    entries (all of them).
pub fn classify_suite() -> Suite<ClassifyDecodeInput, ClassificationList> {
    Suite::new("cognition:vision/classify/decode", "1.0.0")
        .with_case(ConformanceCase::new(
            "empty-logits-empty-list",
            ClassifyDecodeInput::new(vec![], vec![], 5, 0.0),
            ClassificationList { classifications: vec![] },
        ))
        .with_case(ConformanceCase::new(
            "single-class-top-1",
            ClassifyDecodeInput::new(vec![0.8], vec!["cat"], 1, 0.0),
            ClassificationList {
                classifications: vec![cls(0, "cat", 0.8)],
            },
        ))
        .with_case(ConformanceCase::new(
            "descending-score-order",
            ClassifyDecodeInput::new(
                vec![0.1, 0.9, 0.5],
                vec!["cat", "dog", "bird"],
                3,
                0.0,
            ),
            ClassificationList {
                classifications: vec![
                    cls(1, "dog", 0.9),
                    cls(2, "bird", 0.5),
                    cls(0, "cat", 0.1),
                ],
            },
        ))
        .with_case(ConformanceCase::new(
            "top-k-truncation",
            ClassifyDecodeInput::new(
                vec![0.1, 0.9, 0.5, 0.7, 0.3],
                vec!["a", "b", "c", "d", "e"],
                2,
                0.0,
            ),
            ClassificationList {
                classifications: vec![cls(1, "b", 0.9), cls(3, "d", 0.7)],
            },
        ))
        .with_case(ConformanceCase::new(
            "threshold-filter",
            ClassifyDecodeInput::new(
                vec![0.9, 0.4, 0.05],
                vec!["hi", "mid", "lo"],
                5,
                0.3,
            ),
            ClassificationList {
                classifications: vec![cls(0, "hi", 0.9), cls(1, "mid", 0.4)],
            },
        ))
        .with_case(ConformanceCase::new(
            "label-round-trip",
            ClassifyDecodeInput::new(
                vec![0.5],
                vec!["distinctive-label"],
                1,
                0.0,
            ),
            ClassificationList {
                classifications: vec![cls(0, "distinctive-label", 0.5)],
            },
        ))
        .with_case(ConformanceCase::new(
            "k-larger-than-logits-length",
            ClassifyDecodeInput::new(
                vec![0.3, 0.7, 0.5],
                vec!["a", "b", "c"],
                10,
                0.0,
            ),
            ClassificationList {
                classifications: vec![
                    cls(1, "b", 0.7),
                    cls(2, "c", 0.5),
                    cls(0, "a", 0.3),
                ],
            },
        ))
}

/// A reference decoder implementation.  Not the fast path —
/// the yardstick every implementation under test runs against.
pub fn reference_classify_decode(input: &ClassifyDecodeInput) -> ClassificationList {
    let mut entries: Vec<Classification> = input
        .logits
        .iter()
        .enumerate()
        .filter(|(_, &s)| s >= input.score_threshold)
        .map(|(i, &s)| Classification {
            class_id: i as u32,
            label: input.labels.get(i).cloned().unwrap_or_default(),
            score: s,
        })
        .collect();
    entries.sort_by(|a, b| {
        b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal)
    });
    entries.truncate(input.k as usize);
    ClassificationList { classifications: entries }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oracle::ClassificationListOracle;
    use cognition_pipeline_conformance::run_suite;

    #[test]
    fn reference_impl_passes_the_suite() {
        let suite = classify_suite();
        let oracle = ClassificationListOracle::default();
        let report = run_suite(&suite, reference_classify_decode, &oracle);
        assert!(
            report.all_passed(),
            "reference decoder should pass every case; got: {:?}",
            report,
        );
        assert_eq!(report.total(), 7);
    }

    #[test]
    fn identity_impl_fails_at_least_one_case() {
        // A "broken decoder" that returns an empty list
        // regardless of input.
        let suite = classify_suite();
        let oracle = ClassificationListOracle::default();
        let report = run_suite(
            &suite,
            |_input: &ClassifyDecodeInput| ClassificationList::default(),
            &oracle,
        );
        assert!(
            !report.all_passed(),
            "empty-return decoder should fail the non-empty cases",
        );
    }

    #[test]
    fn suite_has_the_seven_named_cases() {
        let suite = classify_suite();
        assert_eq!(suite.cases.len(), 7);
        assert_eq!(suite.cases[0].name, "empty-logits-empty-list");
        assert_eq!(suite.cases[6].name, "k-larger-than-logits-length");
    }
}
