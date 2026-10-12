//! §18 landmarks-decode wasm component.
//!
//! Wraps the pure-Rust z-scale logic in a wit-bindgen shell
//! that exports
//! `tegmentum:cognition-vision/landmarks-decode@1.0.0`.  The
//! implementation is byte-identical to
//! `cognition-hand-landmark-runtime::landmarks_decode::run`;
//! keep it in sync when the runtime crate's algorithm
//! changes.

#![cfg_attr(not(target_family = "wasm"), allow(dead_code))]

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "landmarks-decode-component",
            path: "wit",
            generate_all,
        });
    }

    use bindings::exports::tegmentum::cognition_vision::landmarks_decode::Guest as LandmarksDecodeGuest;
    use bindings::tegmentum::cognition_vision::types::{Landmark, LandmarkList};

    struct Component;

    impl LandmarksDecodeGuest for Component {
        fn run(input: LandmarkList, z_scale: f32) -> LandmarkList {
            let landmarks = input
                .landmarks
                .into_iter()
                .map(|lm| Landmark {
                    x: lm.x,
                    y: lm.y,
                    z: lm.z * z_scale,
                    visibility: lm.visibility,
                })
                .collect();
            LandmarkList { landmarks }
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
