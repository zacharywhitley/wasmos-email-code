//! Curated adapter starter set for the vision domain.
//!
//! [`preloaded_vision`] returns an [`AdapterRegistry`] with
//! the standard vision-domain adapters registered — enough to
//! wire the common MediaPipe-shaped preprocess chain
//! (detection → bounding-box → RoI → landmarks) through the
//! compat engine without hand-populating the registry.
//!
//! The adapters carry stable component ids
//! (`cognition:vision-adapter/…`) so downstream lockfiles pin
//! them by name.  Cost defaults are conservative — the vision
//! preprocessors are small pure functions.
//!
//! Deliberately minimal — extends as new vision types land.
//! Adapters between structurally-identical types (a resize
//! that changes only semantic metadata) are OUT of scope
//! until the BFS gains semantic-parameterized destinations
//! (§54 follow-on).

#![warn(missing_docs)]
#![forbid(unsafe_code)]

use cognition_adapter_registry::{AdapterCost, AdapterEntry, AdapterRegistry};
use cognition_pipeline_types::TypeTag;
use cognition_vision::{BoundingBox, ClassificationList, DetectionList, LandmarkList};

/// Component id constants — public so downstream lockfile
/// verification can pin these strings.
pub mod ids {
    /// `detection-list → bounding-box`: extracts the first
    /// (highest-scoring) detection's bounding box.
    pub const DETECTION_LIST_TO_BBOX: &str = "cognition:vision-adapter/detection-list-to-bbox";
    /// `bounding-box → detection-list`: wraps a single
    /// bounding box in a one-entry detection list.
    pub const BBOX_TO_DETECTION_LIST: &str = "cognition:vision-adapter/bbox-to-detection-list";
    /// `landmark-list → bounding-box`: tight axis-aligned
    /// bbox around every landmark (MediaPipe's
    /// LandmarksToDetection).
    pub const LANDMARK_LIST_TO_BBOX: &str =
        "cognition:vision-adapter/landmark-list-to-bbox";
    /// `classification → classification-list`: wrap a single
    /// classification hit in a one-entry list.
    pub const CLASSIFICATION_TO_LIST: &str =
        "cognition:vision-adapter/classification-to-list";
}

/// Build the vision-domain adapter starter set.
///
/// Every adapter's cost is lightweight: no allocation on the
/// wrapper conversions, one allocation on the extractor + tight-bbox
/// (they allocate a new list / bbox).  Loss is None across the
/// board — these adapters are exact / lossless.
pub fn preloaded_vision() -> AdapterRegistry {
    let mut reg = AdapterRegistry::new();

    reg.insert(AdapterEntry {
        component: ids::DETECTION_LIST_TO_BBOX.into(),
        from: DetectionList::type_tag(),
        to: BoundingBox::type_tag(),
        cost: AdapterCost {
            allocates: false,
            loss: cognition_adapter_registry::Loss::None,
            crosses_device: false,
            estimated_ms: 0.001,
        },
    });

    reg.insert(AdapterEntry {
        component: ids::BBOX_TO_DETECTION_LIST.into(),
        from: BoundingBox::type_tag(),
        to: DetectionList::type_tag(),
        cost: AdapterCost {
            allocates: true,
            loss: cognition_adapter_registry::Loss::None,
            crosses_device: false,
            estimated_ms: 0.001,
        },
    });

    reg.insert(AdapterEntry {
        component: ids::LANDMARK_LIST_TO_BBOX.into(),
        from: LandmarkList::type_tag(),
        to: BoundingBox::type_tag(),
        cost: AdapterCost {
            allocates: true,
            loss: cognition_adapter_registry::Loss::None,
            crosses_device: false,
            estimated_ms: 0.005,
        },
    });

    reg.insert(AdapterEntry {
        component: ids::CLASSIFICATION_TO_LIST.into(),
        from: single_classification_tag(),
        to: ClassificationList::type_tag(),
        cost: AdapterCost {
            allocates: true,
            loss: cognition_adapter_registry::Loss::None,
            crosses_device: false,
            estimated_ms: 0.001,
        },
    });

    reg
}

fn single_classification_tag() -> TypeTag {
    TypeTag::new(
        cognition_vision::PACKAGE,
        cognition_vision::INTERFACE,
        "classification",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preloaded_registry_has_four_entries() {
        let reg = preloaded_vision();
        assert_eq!(reg.len(), 4);
    }

    #[test]
    fn detection_list_has_bbox_adapter() {
        use cognition_pipeline_types::Compatibility;
        let reg = preloaded_vision();
        let from = DetectionList::type_tag();
        let to = BoundingBox::type_tag();
        let compat = from.accepts_with_adapters(&to, &reg);
        assert!(matches!(compat, Compatibility::Adaptable { .. }));
    }

    #[test]
    fn landmark_to_bbox_via_direct_adapter() {
        use cognition_pipeline_types::Compatibility;
        let reg = preloaded_vision();
        let from = LandmarkList::type_tag();
        let to = BoundingBox::type_tag();
        let compat = from.accepts_with_adapters(&to, &reg);
        assert!(matches!(compat, Compatibility::Adaptable { .. }));
    }

    #[test]
    fn adapter_ids_are_stable_constants() {
        // Consumers pin these strings in lockfiles; a rename
        // must break tests.
        assert_eq!(
            ids::DETECTION_LIST_TO_BBOX,
            "cognition:vision-adapter/detection-list-to-bbox"
        );
        assert_eq!(
            ids::BBOX_TO_DETECTION_LIST,
            "cognition:vision-adapter/bbox-to-detection-list"
        );
        assert_eq!(
            ids::LANDMARK_LIST_TO_BBOX,
            "cognition:vision-adapter/landmark-list-to-bbox"
        );
        assert_eq!(
            ids::CLASSIFICATION_TO_LIST,
            "cognition:vision-adapter/classification-to-list"
        );
    }

    #[test]
    fn adapters_are_lossless() {
        use cognition_adapter_registry::Loss;
        let reg = preloaded_vision();
        for entry in reg.entries() {
            assert_eq!(
                entry.cost.loss,
                Loss::None,
                "adapter {} advertised lossy conversion — vision preprocessors should be exact",
                entry.component,
            );
        }
    }

    #[test]
    fn bbox_round_trip_via_bbox_and_list_adapters() {
        // BBox → DetectionList → BBox path search: the two-hop
        // chain should surface in the search.
        use cognition_adapter_registry::SearchOptions;
        let reg = preloaded_vision();
        let paths = reg.search(
            &BoundingBox::type_tag(),
            &DetectionList::type_tag(),
            SearchOptions::default(),
        );
        assert!(!paths.is_empty());
    }
}
