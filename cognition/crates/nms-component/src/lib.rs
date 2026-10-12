//! §18 non-max-suppression wasm component.
//!
//! Wraps the pure-Rust NMS logic in a wit-bindgen shell that
//! exports `tegmentum:cognition-vision/nms@1.0.0`.  The
//! implementation is byte-identical to
//! `cognition-hand-landmark-runtime::nms::run`; keep it in
//! sync when the runtime crate's algorithm changes.

#![cfg_attr(not(target_family = "wasm"), allow(dead_code))]

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "nms-component",
            path: "wit",
            generate_all,
        });
    }

    use bindings::exports::tegmentum::cognition_vision::nms::Guest as NmsGuest;
    use bindings::tegmentum::cognition_vision::types::{
        BoundingBox, Detection, DetectionList,
    };

    struct Component;

    impl NmsGuest for Component {
        fn run(input: DetectionList, iou_threshold: f32) -> DetectionList {
            let threshold = iou_threshold.clamp(0.0, 1.0);

            let mut candidates = input.detections;
            candidates.sort_by(|a, b| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(core::cmp::Ordering::Equal)
            });

            let mut kept: Vec<Detection> = Vec::with_capacity(candidates.len());
            for candidate in candidates {
                let suppress = kept
                    .iter()
                    .any(|k| iou(&k.bbox, &candidate.bbox) > threshold);
                if !suppress {
                    kept.push(candidate);
                }
            }

            DetectionList { detections: kept }
        }
    }

    /// Intersection-over-union between two axis-aligned boxes.
    /// Returns `0.0` when either box has non-positive area or
    /// no overlap.
    fn iou(a: &BoundingBox, b: &BoundingBox) -> f32 {
        if a.width <= 0.0 || a.height <= 0.0 || b.width <= 0.0 || b.height <= 0.0 {
            return 0.0;
        }
        let ax1 = a.x + a.width;
        let ay1 = a.y + a.height;
        let bx1 = b.x + b.width;
        let by1 = b.y + b.height;

        let ix0 = a.x.max(b.x);
        let iy0 = a.y.max(b.y);
        let ix1 = ax1.min(bx1);
        let iy1 = ay1.min(by1);
        let iw = (ix1 - ix0).max(0.0);
        let ih = (iy1 - iy0).max(0.0);
        let inter = iw * ih;
        if inter <= 0.0 {
            return 0.0;
        }
        let a_area = a.width * a.height;
        let b_area = b.width * b.height;
        let union = a_area + b_area - inter;
        if union <= 0.0 {
            0.0
        } else {
            inter / union
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
