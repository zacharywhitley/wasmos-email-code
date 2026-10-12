//! §18 coord-map wasm component.
//!
//! Wraps the pure-Rust normalized-to-pixel coordinate
//! reprojection in a wit-bindgen shell that exports
//! `tegmentum:cognition-vision/coord-map@1.0.0`.  The
//! implementation is byte-identical to
//! `cognition-hand-landmark-runtime::coord_map::run`; keep it
//! in sync when the runtime crate's algorithm changes.

#![cfg_attr(not(target_family = "wasm"), allow(dead_code))]

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "coord-map-component",
            path: "wit",
            generate_all,
        });
    }

    use bindings::exports::tegmentum::cognition_vision::coord_map::Guest as CoordMapGuest;
    use bindings::tegmentum::cognition_vision::types::{
        BoundingBox, Landmark, LandmarkList,
    };

    struct Component;

    impl CoordMapGuest for Component {
        fn run(input: LandmarkList, anchor: BoundingBox) -> LandmarkList {
            let landmarks = input
                .landmarks
                .into_iter()
                .map(|lm| Landmark {
                    x: anchor.x + lm.x * anchor.width,
                    y: anchor.y + lm.y * anchor.height,
                    z: lm.z,
                    visibility: lm.visibility,
                })
                .collect();
            LandmarkList { landmarks }
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
