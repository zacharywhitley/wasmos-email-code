//! Concrete conformance suites for the vision-domain task
//! interfaces (§64).
//!
//! Ships a [`nms_suite`] for the `cognition:vision/nms`
//! operation — any implementation passing the suite is
//! substitutable for another (§64).
//!
//! The suite pairs each input with the expected output; the
//! shipped [`DetectionListOracle`] compares by class_id +
//! bbox-IoU threshold so ordering + minor coordinate drift
//! don't fail the comparison.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod classify;
pub mod nms;
pub mod oracle;

pub use classify::{
    classify_suite, reference_classify_decode, ClassifyDecodeInput,
};
pub use nms::{nms_suite, reference_nms, NmsInput};
pub use oracle::{ClassificationListOracle, DetectionListOracle};
