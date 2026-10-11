//! Vision-domain types for the Cognition Component Pipeline
//! Framework — §17 task interface layer + §18 hand-landmark
//! pipeline example.
//!
//! Deliberately engine-neutral: nothing in this crate references
//! ONNX, TFLite, LiteRT, ORT, ExecuTorch, MediaPipe, or
//! Transformers.js.  Downstream engine adapters and the
//! §17 task interfaces (`cognition:vision/classify`,
//! `cognition:vision/detect`, `cognition:vision/segment`,
//! `cognition:vision/pose`, `cognition:vision/landmarks`)
//! consume these types verbatim.
//!
//! Corresponds to the WIT surface sketched in
//! `docs/spec/cognition-component-pipeline-framework.md` §9:
//!
//! ```wit
//! package tegmentum:cognition-vision@1.0.0;
//! interface types {
//!     record image { width, height, format, data }
//!     enum pixel-format { rgb8, rgba8, gray8, gray16, bgr8 }
//!     record bounding-box { x, y, width, height, confidence }
//!     record detection { bbox, class-id, label, score }
//!     record landmark { x, y, z, visibility }
//!     record landmark-list { landmarks }
//!     record classification { class-id, label, score }
//!     record classification-list { classifications }
//! }
//! ```
//!
//! Feature gates:
//!
//! - **`serde`** — every public type derives Serialize +
//!   Deserialize.
//! - **`pipeline-types`** — every public type gains a `type_tag()`
//!   associated function returning the pinned
//!   [`cognition_pipeline_types::TypeTag`] for that type, so
//!   pipeline builders can wire graphs without hand-authoring
//!   package / interface / name strings.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod bbox;
pub mod classification;
pub mod detection;
pub mod image;
pub mod landmark;

pub use bbox::BoundingBox;
pub use classification::{Classification, ClassificationList};
pub use detection::{Detection, DetectionList};
pub use image::{Image, PixelFormat};
pub use landmark::{Landmark, LandmarkList};

/// The WIT package identifier every type in this crate lives
/// under.  Consumed by the `pipeline-types` feature's `type_tag`
/// helpers; exported here so downstream crates that hand-build
/// TypeTags don't hard-code the string.
pub const PACKAGE: &str = "tegmentum:cognition-vision@1.0.0";

/// The WIT interface identifier that carries the types.
pub const INTERFACE: &str = "types";
