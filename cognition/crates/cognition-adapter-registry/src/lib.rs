//! Adapter registry + bounded shortest-path search (§13).
//!
//! The registry holds one entry per known adapter — a component
//! reference plus the input/output [`TypeTag`] it bridges, plus a
//! multi-axis cost record.  Given a `(from, to)` pair the
//! [`AdapterRegistry::search`] method walks the adapter graph
//! layer-by-layer up to a caller-configured depth bound, and
//! returns every shortest [`AdapterPath`] it finds.  Ranking by
//! cost is the caller's responsibility — the registry returns the
//! shortest-hop chains and lets §54 optimization apply the actual
//! scoring function.
//!
//! [`AdapterRegistry`] implements [`AdapterLookup`], so the
//! compatibility engine's [`TypeTag::accepts_with_adapters`] can
//! consume it directly:
//!
//! ```
//! use cognition_pipeline_types::TypeTag;
//! use cognition_adapter_registry::AdapterRegistry;
//!
//! let registry = AdapterRegistry::new();
//! let a = TypeTag::new("tegmentum:cognition-vision@1.0.0", "types", "image");
//! let b = TypeTag::new("tegmentum:cognition-vision@1.0.0", "types", "image");
//! assert!(a.accepts_with_adapters(&b, &registry).is_direct());
//! ```
//!
//! [`AdapterLookup`]: cognition_pipeline_types::AdapterLookup
//! [`TypeTag::accepts_with_adapters`]: cognition_pipeline_types::TypeTag::accepts_with_adapters

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod cost;
pub mod rank;
pub mod registry;
pub mod search;

pub use cost::{AdapterCost, Loss};
pub use rank::{rank_paths, score_path, Weights};
pub use registry::{AdapterEntry, AdapterRegistry};
pub use search::SearchOptions;
