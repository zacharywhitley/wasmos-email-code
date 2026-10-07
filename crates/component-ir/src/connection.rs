//! Composition connections (design-doc §18).
//!
//! Phase 1's binary front-end does not synthesize connections — those
//! appear once the composition front-end lands in Phase 3. The types
//! are here from day one so verifier and printer can be designed with
//! the final shape in mind.

use crate::ids::{InstanceId, PortId};
use crate::metadata::Origin;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub producer: Endpoint,
    pub consumer: Endpoint,
    pub compatibility: Compatibility,
    pub origin: Origin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub instance: InstanceId,
    pub port: PortId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compatibility {
    /// Structurally identical types; the composition tool guarantees
    /// this invariant.
    Exact,
    /// Compatible via an adapter the compiler emits.
    #[allow(dead_code)]
    AdaptedViaAdapter,
}
