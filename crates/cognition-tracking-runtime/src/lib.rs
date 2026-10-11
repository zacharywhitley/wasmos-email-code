//! Pure-Rust tracker utilities for the Cognition capability
//! API's `track` operation.
//!
//! See the crate-level docs in `Cargo.toml` for the shape.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

mod bbox;
mod bytetrack;
mod hungarian;
mod kalman;
pub mod snapshot;
mod track;

pub use bbox::BBox;
pub use bytetrack::{ByteTrack, ByteTrackConfig, ByteTrackOutput};
pub use hungarian::hungarian;
pub use kalman::KalmanFilter;
pub use snapshot::{
    restore_bytetrack, snapshot_bytetrack, SnapshotError, VARIANT_BYTETRACK,
    VARIANT_SAM2_MEMORY,
};
pub use track::{Track, TrackState, TrackStore};

/// Convenience alias — an observation the tracker consumes on
/// each frame.  Pairs a detection box with its score and label.
#[derive(Debug, Clone, PartialEq)]
pub struct Observation {
    /// Detection box (source-image coordinates).
    pub bbox: BBox,
    /// Detection score in `[0.0, 1.0]`.
    pub score: f32,
    /// Class label from the detector's label set.
    pub label: String,
}
