//! §36 reproducibility lockfile.
//!
//! A [`Lockfile`] captures the resolver's decisions for one
//! pipeline compilation:
//!
//! - `pipeline_digest` — content-addressed id of the compiled
//!   pipeline graph ([`PipelineIdentity`] hex form).
//! - `component_pins` — one [`ComponentPin`] per node in the
//!   graph, recording the exact component id + version + digest
//!   the resolver picked.  Two builds producing the same
//!   pinned set produce byte-identical outputs.
//! - `adapter_pins` — one [`AdapterPin`] per adapter chain the
//!   resolver escalated an Adaptable edge onto.  Preserves the
//!   chain the user accepted (§12 no-silent-scaffolding).
//!
//! [`Lockfile::canonicalize`] returns the deterministic CBOR
//! bytes via cognition-pipeline-canonical; two lockfiles
//! representing the same resolver decisions produce identical
//! bytes.  `Lockfile::digest` hashes those bytes to a stable id
//! consumers can pin as their "the resolver decided X" primary
//! key.
//!
//! [`PipelineIdentity`]: cognition_pipeline_canonical::PipelineIdentity

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod entries;
pub mod lockfile;

pub use entries::{AdapterPin, ComponentPin};
pub use lockfile::{Lockfile, LockfileError};
