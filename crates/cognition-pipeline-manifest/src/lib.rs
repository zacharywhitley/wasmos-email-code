//! §34 human-readable pipeline manifest parser.
//!
//! Reads a compact TOML manifest and produces a
//! [`cognition_typed_plan::TypedPlan`] the validator +
//! compiler consume.
//!
//! Manifest shape:
//!
//! ```toml
//! execution_mode = "stream"        # optional: request-response (default) | stream | session
//! determinism    = "audit"         # optional: strict | audit (default) | relaxed
//! trust_floor    = "local"         # optional: vendor | community | local (default) | untrusted
//! granted_capabilities = ["host:camera@1.0.0"]
//!
//! [[nodes]]
//! id        = "source"
//! component = "cognition:source-image"
//! lifecycle = "function"           # optional: function (default) | resource-instance | stream-processor
//! determinism = "strict"           # optional
//! hint      = { kind = "prefer-gpu" }  # optional
//!
//! [[edges]]
//! source = "source.out"            # node.port
//! target = "sink.in"
//! tag    = "tegmentum:cognition-vision@1.0.0/types#image"  # package/interface#name
//! mode   = "value"                 # optional: value (default) | stream | resource
//! queue  = { capacity = 1, policy = "backpressure" }  # optional
//! ```

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod encode;
pub mod parse;
pub mod schema;

pub use encode::{to_toml_str, EncodeError};
pub use parse::{from_toml_str_typed_plan, from_toml_typed_plan, ManifestError};
pub use schema::{Manifest, ManifestEdge, ManifestNode};
