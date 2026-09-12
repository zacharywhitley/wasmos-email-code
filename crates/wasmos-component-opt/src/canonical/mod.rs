//! Canonical boundary elision — analysis and rewrite.
//!
//! See `docs/canonical-boundary-elision.md` for the design. This
//! module implements the pieces the design's §41 lays out:
//!
//! ```text
//! canonical/
//! ├── options   — NormalizedCanonicalOptions + normalize
//! ├── candidate — BoundaryCandidate + backward walk
//! ├── proof     — BoundaryElisionProof + prove_elidable
//! └── barriers  — ElisionBarrier enum
//! ```
//!
//! Layered so analysis, proof, and rewrite stay decoupled per §45.

pub mod barriers;
pub mod candidate;
pub mod options;
pub mod proof;
pub mod requirements;

pub use barriers::ElisionBarrier;
pub use candidate::{BoundaryCandidate, CorePathNode, find_boundary_candidates};
pub use options::{NormalizedCanonicalOptions, StringEncoding, normalize_options};
pub use proof::{BoundaryElisionProof, ElisionVerdict, ProofResult, prove_elidable};
pub use requirements::{CanonicalRequirements, compute as compute_requirements};
