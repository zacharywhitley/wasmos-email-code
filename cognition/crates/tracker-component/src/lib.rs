//! §18 tracker wasm component.
//!
//! Wraps the stateless passthrough form of the tracker in a
//! wit-bindgen shell that exports
//! `tegmentum:cognition-vision/tracker@1.0.0`.  The
//! implementation is byte-identical to
//! `cognition-hand-landmark-runtime::tracker::run`.  A
//! stateful variant needs a resource-shaped WIT interface
//! (`update(current) -> smoothed`) that's a later interface
//! revision.

#![cfg_attr(not(target_family = "wasm"), allow(dead_code))]

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "tracker-component",
            path: "wit",
            generate_all,
        });
    }

    use bindings::exports::tegmentum::cognition_vision::tracker::Guest as TrackerGuest;
    use bindings::tegmentum::cognition_vision::types::LandmarkList;

    struct Component;

    impl TrackerGuest for Component {
        fn run(input: LandmarkList, _smoothing_factor: f32) -> LandmarkList {
            // Stateless passthrough — see the crate docstring.
            input
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
