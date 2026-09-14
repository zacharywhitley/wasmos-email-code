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
pub use candidate::{find_boundary_candidates, BoundaryCandidate, CorePathNode};
pub use options::{normalize_options, NormalizedCanonicalOptions, StringEncoding};
pub use proof::{prove_elidable, BoundaryElisionProof, ElisionVerdict, ProofResult};
pub use requirements::{compute as compute_requirements, CanonicalRequirements};
