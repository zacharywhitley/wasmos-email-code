//! Canonical serialization + digest for a
//! [`PipelineGraph`] — §33 of the Component Pipeline Framework.
//!
//! Two-pass encoder:
//!
//! 1. Serialize the graph to a [`ciborium::Value`] via serde.
//! 2. Walk the value tree, sorting every map's entries per
//!    RFC 8949 §4.2.1 Length-First canonical key ordering.
//! 3. Re-serialize the normalized value to bytes (ciborium
//!    already emits definite-length encodings, satisfying the
//!    other canonical rule the resolver cares about).
//!
//! The resulting bytes hash to a stable digest — same graph
//! (regardless of field-declaration order or manifest source
//! format) always hashes to the same value.  Downstream systems
//! that need a content-addressed pipeline id (§7 pipeline
//! identity, §36 reproducibility, resolver-side caching)
//! consume the digest.
//!
//! ```ignore
//! // Sketch (types shown for reference — build a real TypedPlan
//! // via cognition_typed_plan for a compilable example):
//! use cognition_pipeline_canonical::{canonicalize, digest};
//!
//! let plan = /* cognition_typed_plan::TypedPlan */ todo!();
//! let bytes = canonicalize(&plan).unwrap();
//! let d = digest(&bytes);
//! assert_eq!(d.len(), 32); // sha256 = 32 bytes
//! ```
//!
//! [`PipelineGraph`]: cognition_typed_plan::TypedPlan

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod encode;
pub mod hash;
pub mod identity;

pub use encode::{canonicalize, canonicalize_value, decode, CanonicalError};
pub use hash::{digest, digest_hex};
pub use identity::PipelineIdentity;
