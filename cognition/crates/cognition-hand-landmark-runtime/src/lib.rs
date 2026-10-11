//! Pure-Rust implementations of the §18 hand-landmark
//! pipeline's non-ML utility stages.
//!
//! Signatures mirror
//! `crates/cognition-vision/wit/hand-landmark-stages.wit`
//! verbatim so a wasm-component wrapper is a thin
//! wit-bindgen shell around each function.  Consumers of the
//! B.3 concrete driver (see `docs/b3-concrete-driver-design.md`)
//! call these functions directly to feed a running
//! `HandTracker` implementation.
//!
//! Every function is a deterministic pure transform — no
//! allocations that outlive the call, no wasi:nn dependency,
//! no state kept between calls (with the deliberate exception
//! of [`tracker::run_stateful`] which returns updated state).

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod coord_map;
pub mod landmarks_decode;
pub mod nms;
pub mod resize_normalize;
pub mod roi_extract;
pub mod tracker;
