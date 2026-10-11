//! [`Classification`] and [`ClassificationList`] — image / audio
//! / text classifier output.
//!
//! One classification carries the argmax id + human-readable
//! label + score.  Classifiers typically emit the top-k as a
//! [`ClassificationList`] sorted descending by score.

/// One classifier hit.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Classification {
    /// Numeric class id — argmax over the model's label space.
    pub class_id: u32,
    /// Human-readable class label from the model's label map.
    /// May be empty when the model doesn't ship a label map.
    pub label: String,
    /// Softmax / sigmoid confidence in `[0.0, 1.0]`.
    pub score: f32,
}

impl Classification {
    /// Build the [`TypeTag`] for a single-classification edge
    /// (feature-gated: `pipeline-types`).
    ///
    /// [`TypeTag`]: cognition_pipeline_types::TypeTag
    #[cfg(feature = "pipeline-types")]
    pub fn type_tag() -> cognition_pipeline_types::TypeTag {
        cognition_pipeline_types::TypeTag::new(
            crate::PACKAGE,
            crate::INTERFACE,
            "classification",
        )
    }
}

/// A top-k classification result.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ClassificationList {
    /// The hits, typically ordered descending by score.
    pub classifications: Vec<Classification>,
}

impl ClassificationList {
    /// Build the [`TypeTag`] for a classification-list edge.
    #[cfg(feature = "pipeline-types")]
    pub fn type_tag() -> cognition_pipeline_types::TypeTag {
        cognition_pipeline_types::TypeTag::new(
            crate::PACKAGE,
            crate::INTERFACE,
            "classification-list",
        )
    }

    /// Retain the top `k` by score, dropping the rest.  Preserves
    /// the input order among the kept entries when scores tie.
    pub fn top_k(&mut self, k: usize) {
        self.classifications.sort_by(|a, b| {
            b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal)
        });
        self.classifications.truncate(k);
    }

    /// The single best classification, `None` on empty list.
    /// Doesn't mutate.
    pub fn best(&self) -> Option<&Classification> {
        self.classifications.iter().max_by(|a, b| {
            a.score.partial_cmp(&b.score).unwrap_or(std::cmp::Ordering::Equal)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(id: u32, score: f32) -> Classification {
        Classification { class_id: id, label: String::new(), score }
    }

    #[test]
    fn best_returns_max_score() {
        let list = ClassificationList {
            classifications: vec![c(0, 0.1), c(1, 0.9), c(2, 0.5)],
        };
        assert_eq!(list.best().unwrap().class_id, 1);
    }

    #[test]
    fn top_k_keeps_highest_scored() {
        let mut list = ClassificationList {
            classifications: vec![c(0, 0.1), c(1, 0.9), c(2, 0.5)],
        };
        list.top_k(2);
        assert_eq!(list.classifications.len(), 2);
        assert_eq!(list.classifications[0].class_id, 1);
        assert_eq!(list.classifications[1].class_id, 2);
    }

    #[test]
    fn best_on_empty_is_none() {
        assert!(ClassificationList::default().best().is_none());
    }
}
